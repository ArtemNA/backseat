//! Waiting for what comes first: a word from another thread, or something to do on a socket.
//!
//! The thread sleeps until then. Looking at both each millisecond instead woke the processor
//! about 1000 times a second for every room (0.6.1).

use std::net::TcpStream;
use std::sync::{mpsc, Arc};
use std::time::Instant;

/// Wakes the one thread that waits on it. A ring with nobody waiting is kept for the next wait.
#[derive(Clone)]
pub(crate) struct Bell(Arc<sys::Bell>, #[cfg(test)] Arc<std::sync::atomic::AtomicUsize>);

impl Bell {
    pub fn new() -> Self {
        Self(
            Arc::new(sys::Bell::new().expect("a wake-up event")),
            #[cfg(test)]
            Arc::default(),
        )
    }

    /// How often it was waited on.
    #[cfg(test)]
    pub fn waits(&self) -> usize {
        self.1.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn ring(&self) {
        self.0.ring();
    }

    /// Sleeps until a ring, something new on `socket`, or `until`. It may also return for nothing.
    pub fn wait(&self, socket: Option<&Watch>, until: Instant) {
        #[cfg(test)]
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        // Rounded up: a wait cut to 0 ms would spin until the time comes.
        let ms = left.as_millis().min(60_000) as u32 + 1;
        if self.0.wait(socket.map(|w| &w.0), ms).is_err() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// A socket `Bell::wait` can wait for. It does not block while this lives, nor after; read it until
/// it has nothing more before each wait. Drop this before the socket is closed or made to block.
pub(crate) struct Watch(sys::Watch);

impl Watch {
    pub fn new(s: &TcpStream) -> std::io::Result<Self> {
        s.set_nonblocking(true)?;
        sys::Watch::new(s).map(Self)
    }

    /// Whether something still waits to be sent: then a wait also ends when it can be.
    pub fn sending(&mut self, waits: bool) {
        self.0.sending(waits);
    }
}

/// A channel's sender that rings when it has sent something, and when it is gone.
pub(crate) struct Sender<T> {
    // Dropped in this order: who is woken by the end finds the channel closed.
    tx: mpsc::Sender<T>,
    bell: Last,
}

struct Last(Bell);

impl Drop for Last {
    fn drop(&mut self) {
        self.0.ring();
    }
}

impl<T> Sender<T> {
    pub fn send(&self, t: T) -> Result<(), mpsc::SendError<T>> {
        self.tx.send(t)?;
        self.bell.0.ring();
        Ok(())
    }

    #[cfg(test)]
    pub fn bell(&self) -> &Bell {
        &self.bell.0
    }

    /// Wakes the other side for something that is not in the channel.
    pub fn ring(&self) {
        self.bell.0.ring();
    }
}

/// A channel whose reader waits on `bell`.
pub(crate) fn channel<T>(bell: &Bell) -> (Sender<T>, mpsc::Receiver<T>) {
    let (tx, rx) = mpsc::channel();
    (Sender { tx, bell: Last(bell.clone()) }, rx)
}

#[cfg(windows)]
mod sys {
    use std::io::{Error, Result};
    use std::net::TcpStream;
    use std::os::windows::io::{AsRawHandle, AsRawSocket, FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::{HANDLE, WAIT_FAILED};
    use windows::Win32::Networking::WinSock::{WSAEventSelect, FD_CLOSE, FD_READ, FD_WRITE, SOCKET, WSAEVENT};
    use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};

    /// An event that a wait which ends by it resets.
    struct Event(OwnedHandle);

    impl Event {
        fn new() -> Result<Self> {
            let h = unsafe { CreateEventW(None, false, false, None) }?;
            Ok(Self(unsafe { OwnedHandle::from_raw_handle(h.0) }))
        }

        fn handle(&self) -> HANDLE {
            HANDLE(self.0.as_raw_handle())
        }
    }

    pub struct Bell(Event);

    impl Bell {
        pub fn new() -> Result<Self> {
            Event::new().map(Self)
        }

        pub fn ring(&self) {
            let _ = unsafe { SetEvent(self.0.handle()) };
        }

        pub fn wait(&self, socket: Option<&Watch>, ms: u32) -> Result<()> {
            let both = [self.0.handle(), socket.map_or(HANDLE::default(), |w| w.event.handle())];
            let on = if socket.is_some() { &both[..] } else { &both[..1] };
            match unsafe { WaitForMultipleObjects(on, false, ms) } {
                WAIT_FAILED => Err(Error::last_os_error()),
                _ => Ok(()),
            }
        }
    }

    /// The system sets the event when data comes, when the other side closes, and when a send that
    /// found no room can go on. It does so once: again after a read, or after another such send.
    pub struct Watch {
        socket: SOCKET,
        event: Event,
    }

    impl Watch {
        pub fn new(s: &TcpStream) -> Result<Self> {
            let w = Self { socket: SOCKET(s.as_raw_socket() as usize), event: Event::new()? };
            w.select((FD_READ | FD_WRITE | FD_CLOSE) as i32)?;
            Ok(w)
        }

        fn select(&self, what: i32) -> Result<()> {
            match unsafe { WSAEventSelect(self.socket, Some(WSAEVENT(self.event.handle().0 as isize)), what) } {
                0 => Ok(()),
                _ => Err(Error::last_os_error()),
            }
        }

        pub fn sending(&mut self, _: bool) {}
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            // A socket with events asked for cannot be made to block again.
            let _ = self.select(0);
        }
    }
}

#[cfg(unix)]
mod sys {
    use std::ffi::{c_int, c_short};
    use std::io::{Error, ErrorKind, Read, Result, Write};
    use std::net::TcpStream;
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::net::UnixStream;

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: c_short,
        revents: c_short,
    }

    const POLLIN: c_short = 1;
    const POLLOUT: c_short = 4;

    #[cfg(target_os = "linux")]
    type Count = std::ffi::c_ulong;
    #[cfg(not(target_os = "linux"))]
    type Count = std::ffi::c_uint;

    extern "C" {
        fn poll(fds: *mut PollFd, n: Count, ms: c_int) -> c_int;
    }

    pub struct Bell {
        ring: UnixStream,
        rung: UnixStream,
    }

    impl Bell {
        pub fn new() -> Result<Self> {
            let (ring, rung) = UnixStream::pair()?;
            ring.set_nonblocking(true)?;
            rung.set_nonblocking(true)?;
            Ok(Self { ring, rung })
        }

        pub fn ring(&self) {
            // No room: it is rung already.
            let _ = (&self.ring).write(&[1]);
        }

        pub fn wait(&self, socket: Option<&Watch>, ms: u32) -> Result<()> {
            let mut on = [PollFd { fd: self.rung.as_raw_fd(), events: POLLIN, revents: 0 }, PollFd { fd: -1, events: 0, revents: 0 }];
            if let Some(w) = socket {
                on[1] = PollFd { fd: w.fd, events: if w.sending { POLLIN | POLLOUT } else { POLLIN }, revents: 0 };
            }
            if unsafe { poll(on.as_mut_ptr(), on.len() as Count, ms as c_int) } < 0 {
                return Some(Error::last_os_error()).filter(|e| e.kind() != ErrorKind::Interrupted).map_or(Ok(()), Err);
            }
            if on[0].revents != 0 {
                let mut buf = [0; 256];
                while matches!((&self.rung).read(&mut buf), Ok(n) if n == buf.len()) {}
            }
            Ok(())
        }
    }

    pub struct Watch {
        fd: RawFd,
        sending: bool,
    }

    impl Watch {
        pub fn new(s: &TcpStream) -> Result<Self> {
            Ok(Self { fd: s.as_raw_fd(), sending: false })
        }

        pub fn sending(&mut self, waits: bool) {
            self.sending = waits;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    const LONG: Duration = Duration::from_secs(20);

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (a, l.accept().unwrap().0)
    }

    /// Waits until `done`, and fails if nothing woke it for that.
    fn woken(bell: &Bell, w: Option<&Watch>, what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + LONG;
        while !done() {
            assert!(Instant::now() < end, "not woken: {what}");
            bell.wait(w, end);
        }
    }

    #[test]
    fn a_ring_before_the_wait_is_not_lost() {
        let bell = Bell::new();
        bell.ring();
        let t = Instant::now();
        bell.wait(None, t + LONG);
        assert!(t.elapsed() < LONG / 2);
        // It is used up by that: the next one waits.
        let t = Instant::now();
        bell.wait(None, t + Duration::from_millis(200));
        assert!(t.elapsed() >= Duration::from_millis(150), "{:?}", t.elapsed());
    }

    #[test]
    fn a_message_and_the_end_of_a_channel_wake() {
        let bell = Bell::new();
        let (tx, rx) = channel(&bell);
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            tx.send(7).unwrap();
            std::thread::sleep(Duration::from_millis(100));
        });
        woken(&bell, None, "a message", || rx.try_recv() == Ok(7));
        woken(&bell, None, "the end", || rx.try_recv() == Err(mpsc::TryRecvError::Disconnected));
        t.join().unwrap();
    }

    #[test]
    fn a_socket_wakes_for_data_for_room_and_for_its_end() {
        let bell = Bell::new();
        let (mut ours, mut theirs) = pair();
        let mut w = Watch::new(&ours).unwrap();
        let mut buf = [0u8; 65536];
        for i in 0..3u8 {
            let mut them = theirs.try_clone().unwrap();
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                them.write_all(&[i]).unwrap();
            });
            woken(&bell, Some(&w), "data", || matches!(ours.read(&mut buf), Ok(1)) && buf[0] == i);
            t.join().unwrap();
        }
        // Full: it goes on when the other side reads.
        let mut sent = 0;
        loop {
            match ours.write(&buf) {
                Ok(n) => sent += n,
                Err(e) => break assert_eq!(e.kind(), ErrorKind::WouldBlock),
            }
        }
        w.sending(true);
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let mut buf = vec![0u8; 65536];
            let mut got = 0;
            while got < sent {
                got += theirs.read(&mut buf).unwrap();
            }
            theirs
        });
        let _ = ours.read(&mut buf);
        woken(&bell, Some(&w), "room to send", || ours.write(&[9]).is_ok());
        w.sending(false);
        let theirs = t.join().unwrap();
        drop(theirs);
        woken(&bell, Some(&w), "the end", || !matches!(ours.read(&mut buf), Err(e) if e.kind() == ErrorKind::WouldBlock));
        // And it can block again.
        drop(w);
        ours.set_nonblocking(false).unwrap();
    }
}

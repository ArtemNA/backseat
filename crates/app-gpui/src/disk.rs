//! What the window needs to know of files, and the files it writes. All of it touches the disk
//! (a network folder, now and then): called off the UI thread only. What is drawn comes from
//! what was found here before (`ChatPanel::looks`).

use backseat_core::chats;
use chat::ui_thread;
use gpui_kit::{ClipboardEntry, ClipboardItem, ImageFormat};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The most pixels a picture from the chat may have to be shown (40 MP: a big photo; past it a
/// picture is shown as a file, never decoded).
const MAX_PICTURE_PIXELS: u64 = 40_000_000;

/// A file as it was when looked at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// 0 also when it is gone.
    pub size: u64,
    changed: Option<SystemTime>,
    /// Its size in pixels, when it is a picture to show.
    pub picture: Option<(u32, u32)>,
    /// An animation whose frames are still counted (`chats::animation_ok`): its size, `picture`
    /// once they are found fine.
    counting: Option<(u32, u32)>,
}

pub type Looks = HashMap<PathBuf, Look>;

/// `paths` looked at now; `known` is what was found before: a file as it was then is not read
/// again.
pub fn look_at(paths: impl IntoIterator<Item = PathBuf>, known: &Looks) -> Looks {
    paths
        .into_iter()
        .map(|p| {
            // From others: a decoder that panics on it makes it a file, no picture.
            let look = std::panic::catch_unwind(|| look(&p, known.get(&p))).unwrap_or_else(|_| {
                eprintln!("chat: a picture's header broke its reader; shown as a file");
                Look { size: std::fs::metadata(&p).map_or(0, |m| m.len()), ..Look::default() }
            });
            (p, look)
        })
        .collect()
}

fn look(path: &Path, was: Option<&Look>) -> Look {
    ui_thread::disk("a file in the chat");
    let Ok(m) = std::fs::metadata(path) else {
        // Gone: a picture shown stays drawn, with its card.
        return Look { size: 0, ..was.cloned().unwrap_or_default() };
    };
    let (size, changed) = (m.len(), m.modified().ok());
    let mut look = match was {
        Some(w) if w.size == size && w.changed == changed => w.clone(),
        _ => {
            let (picture, counting) = match picture(path, size) {
                Some((d, true)) => (None, Some(d)),
                Some((d, false)) => (Some(d), None),
                None => (None, None),
            };
            Look { size, changed, picture, counting }
        }
    };
    // An animation is drawn frame by frame at full size: all its frames within 256 MB (a long
    // one, or one over 16 MB, shows as a file). Counted on a thread of its own: the chat is read
    // again once it is known.
    if let Some((w, h)) = look.counting {
        if let Some(ok) = chats::animation_ok(path, w, h) {
            look.counting = None;
            look.picture = ok.then_some((w, h));
        }
    }
    look
}

/// A picture's own size, if it is one to show, and whether it is animated: a picture by what is
/// inside (its header, not its name: PNG, JPEG, GIF, WebP, BMP), at most `MAX_PICTURE_PIXELS` (a
/// "picture" of 100000x100000 is a way to eat the memory when decoded) and 32 MB (GPUI reads the
/// whole file to show it).
fn picture(path: &Path, size: u64) -> Option<((u32, u32), bool)> {
    use image::ImageFormat as F;
    if size > 32 << 20 {
        return None;
    }
    let r = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let animated = match r.format()? {
        F::Png | F::Jpeg | F::Bmp => false,
        F::Gif | F::WebP => true,
        _ => return None,
    };
    let (w, h) = r.into_dimensions().ok()?;
    (w > 0 && h > 0 && (w as u64) * (h as u64) <= MAX_PICTURE_PIXELS && w.max(h) <= 8192).then_some(((w, h), animated))
}

/// Those of `paths` that are files (not folders, not gone).
pub fn files_of(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    ui_thread::disk("files attached");
    paths.into_iter().filter(|p| p.is_file()).collect()
}

/// What a paste holds as files to share: files copied in Explorer as they are; a picture (a
/// screenshot) saved as a file first, in %LOCALAPPDATA%\Backseat\pasted (it must stay on disk
/// while others download it).
pub fn pasted_files(item: &ClipboardItem) -> Vec<PathBuf> {
    let dir = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Backseat").join("pasted"));
    pasted_files_in(item, dir)
}

/// pasted_files, saving pictures in `dir`. Some screenshot tools put the shot on the
/// clipboard twice, as a file and as a picture: the files win, so it is shared once.
fn pasted_files_in(item: &ClipboardItem, dir: Option<PathBuf>) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in item.entries() {
        if let ClipboardEntry::ExternalPaths(p) = e {
            out.extend(files_of(p.paths().to_vec()));
        }
    }
    if !out.is_empty() {
        return out;
    }
    for e in item.entries() {
        match e {
            ClipboardEntry::Image(img) => {
                let ext = match img.format() {
                    ImageFormat::Png => "png",
                    ImageFormat::Jpeg => "jpg",
                    ImageFormat::Webp => "webp",
                    ImageFormat::Gif => "gif",
                    ImageFormat::Bmp => "bmp",
                    _ => "png",
                };
                let Some(dir) = dir.as_ref() else { continue };
                ui_thread::disk("a picture pasted");
                let _ = std::fs::create_dir_all(dir);
                let ms = SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                let path = dir.join(format!("picture-{ms}.{ext}"));
                if std::fs::write(&path, img.bytes()).is_ok() {
                    out.push(path);
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod paste_tests {
    use super::pasted_files_in;
    use gpui_kit::{ClipboardEntry, ClipboardItem, ExternalPaths, Image, ImageFormat};

    /// A screenshot tool that puts the shot on the clipboard as a file and as a picture:
    /// one file is shared, not the same shot twice under two names.
    #[test]
    fn file_and_picture_of_one_shot_share_once() {
        let dir = std::env::temp_dir().join(format!("backseat-paste-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shot = dir.join("{3DBA9178}.png");
        std::fs::write(&shot, b"png").unwrap();
        let item = ClipboardItem {
            entries: vec![
                ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, b"png".to_vec())),
                ClipboardEntry::ExternalPaths(ExternalPaths(vec![shot.clone()].into())),
            ],
        };
        let got = pasted_files_in(&item, Some(dir.join("pasted")));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, vec![shot]);
    }

    /// A picture alone (a screenshot copied as a picture only) is still saved and shared.
    #[test]
    fn picture_alone_is_saved() {
        let dir = std::env::temp_dir().join(format!("backseat-paste-test-img-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let item = ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, b"png".to_vec()));
        let got = pasted_files_in(&item, Some(dir.clone()));
        let ok = got.len() == 1 && got[0].starts_with(&dir) && std::fs::read(&got[0]).ok().as_deref() == Some(&b"png"[..]);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ok, "{got:?}");
    }
}

#[cfg(test)]
mod look_tests {
    use super::*;

    /// A file is read once while it stays as it was, and again when it changed; one gone keeps
    /// what was drawn, and has no size.
    #[test]
    fn a_file_is_looked_at_again_only_when_it_changed() {
        let dir = std::env::temp_dir().join(format!("backseat-look-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.png");
        let look = |known: &Looks| look_at([p.clone()], known);
        image::RgbaImage::new(3, 2).save(&p).unwrap();
        let first = look(&Looks::new());
        // Known to be another size, to see whether it is read.
        let mut marked = first.clone();
        marked.get_mut(&p).unwrap().picture = Some((9, 9));
        let same = look(&marked);
        image::RgbaImage::new(30, 20).save(&p).unwrap();
        let changed = look(&marked);
        std::fs::write(&p, b"no picture").unwrap();
        let text = look(&changed);
        std::fs::remove_file(&p).unwrap();
        let gone = look(&changed);
        let never = look(&Looks::new());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(first[&p].picture, Some((3, 2)));
        assert!(first[&p].size > 0);
        assert_eq!(same, marked);
        assert_eq!(changed[&p].picture, Some((30, 20)));
        assert_eq!((text[&p].picture, text[&p].size), (None, 10));
        assert_eq!((gone[&p].picture, gone[&p].size), (Some((30, 20)), 0));
        assert_eq!(never[&p], Look::default());
    }
}

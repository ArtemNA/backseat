import asyncio,ssl,sys
to=int(sys.argv[1]); c=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); c.load_cert_chain(sys.argv[2],sys.argv[3])
async def cp(r,w):
    try:
        while d:=await r.read(65536): w.write(d); await w.drain()
    except Exception: pass
    try: w.close()
    except Exception: pass
async def h(r,w):
    a,b=await asyncio.open_connection('127.0.0.1',to)
    await asyncio.gather(cp(r,b),cp(a,w))
async def m():
    s=await asyncio.start_server(h,'127.0.0.1',0,ssl=c); print(s.sockets[0].getsockname()[1],flush=True); await s.serve_forever()
asyncio.run(m())

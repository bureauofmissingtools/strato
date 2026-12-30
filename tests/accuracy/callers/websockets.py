import asyncio

from websockets.sync.client import ClientConnection, connect


async def receive_inline(connection: ClientConnection):
    return connection.recv()


async def receive_in_worker(connection: ClientConnection):
    return await asyncio.to_thread(connection.recv)


async def direct_connect(uri: str):
    return connect(uri, proxy=None)


async def connect_on_worker(uri: str):
    return await asyncio.to_thread(connect, uri, proxy=None)

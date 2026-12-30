import asyncio

from websockets.sync.client import ClientConnection


async def receive_inline(connection: ClientConnection):
    return connection.recv()


async def receive_in_worker(connection: ClientConnection):
    return await asyncio.to_thread(connection.recv)

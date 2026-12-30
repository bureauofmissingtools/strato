import asyncio

from sqlalchemy.util.queue import Queue


async def wait_for_item(queue: Queue):
    return queue.get()


async def wait_with_timeout(queue: Queue):
    return queue.get(timeout=1)


async def poll(queue: Queue):
    return queue.get_nowait()


async def wait_on_worker(queue: Queue):
    return await asyncio.to_thread(queue.get)

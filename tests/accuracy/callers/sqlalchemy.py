import asyncio

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import Session
from sqlalchemy.util.queue import Queue


async def wait_for_item(queue: Queue):
    return queue.get()


async def wait_with_timeout(queue: Queue):
    return queue.get(timeout=1)


async def poll(queue: Queue):
    return queue.get_nowait()


async def wait_on_worker(queue: Queue):
    return await asyncio.to_thread(queue.get)


async def sync_query(db: Session):
    return db.execute(text("SELECT 1"))


async def async_query(db: AsyncSession):
    return await db.execute(text("SELECT 1"))

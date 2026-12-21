import asyncio

from storage import save_catalog


async def ingest():
    save_catalog()


async def retry():
    await asyncio.to_thread(save_catalog)

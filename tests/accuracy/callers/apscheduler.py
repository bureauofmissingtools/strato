import asyncio

from apscheduler.schedulers.asyncio import AsyncIOScheduler
from apscheduler.schedulers.background import BackgroundScheduler
from apscheduler.schedulers.blocking import BlockingScheduler


async def start_foreground(scheduler: BlockingScheduler):
    scheduler.start()


async def start_foreground_offloaded(scheduler: BlockingScheduler):
    await asyncio.to_thread(scheduler.start)


async def stop_background(scheduler: BackgroundScheduler):
    scheduler.shutdown(wait=False)


async def stop_background_offloaded(scheduler: BackgroundScheduler):
    await asyncio.to_thread(scheduler.shutdown, wait=False)


async def save_jobs(scheduler: AsyncIOScheduler, path: str):
    scheduler.export_jobs(path)


async def load_jobs(scheduler: AsyncIOScheduler, path: str):
    scheduler.import_jobs(path)


async def save_jobs_offloaded(scheduler: AsyncIOScheduler, path: str):
    await asyncio.to_thread(scheduler.export_jobs, path)


async def load_jobs_offloaded(scheduler: AsyncIOScheduler, path: str):
    await asyncio.to_thread(scheduler.import_jobs, path)

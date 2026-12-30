import asyncio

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

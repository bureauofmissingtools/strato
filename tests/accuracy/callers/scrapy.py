import asyncio

from scrapy import Spider
from scrapy.core.scheduler import Scheduler
from scrapy.crawler import Crawler
from scrapy.dupefilters import BaseDupeFilter
from scrapy.extensions.feedexport import FileFeedStorage
from scrapy.pqueues import ScrapyPriorityQueue
from scrapy.squeues import FifoMemoryQueue, PickleFifoDiskQueue


def _build_queue(crawler: Crawler, dupefilter: BaseDupeFilter, jobdir: str):
    return Scheduler(
        dupefilter,
        jobdir=jobdir,
        dqclass=PickleFifoDiskQueue,
        mqclass=FifoMemoryQueue,
        pqclass=ScrapyPriorityQueue,
        crawler=crawler,
        stats=crawler.stats,
    )


async def build_queue(crawler: Crawler, dupefilter: BaseDupeFilter, jobdir: str):
    return _build_queue(crawler, dupefilter, jobdir)


async def build_queue_offloaded(
    crawler: Crawler, dupefilter: BaseDupeFilter, jobdir: str
):
    return await asyncio.to_thread(_build_queue, crawler, dupefilter, jobdir)


async def resume_queue(queue: Scheduler, spider: Spider):
    return queue.open(spider)


async def resume_queue_offloaded(queue: Scheduler, spider: Spider):
    return await asyncio.to_thread(queue.open, spider)


async def open_feed(storage: FileFeedStorage, spider: Spider):
    return storage.open(spider)


async def open_feed_offloaded(storage: FileFeedStorage, spider: Spider):
    return await asyncio.to_thread(storage.open, spider)

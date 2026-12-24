import asyncio
import time
from itertools import islice

def rows():
    time.sleep(1)
    yield 1

async def run():
    items = islice(rows(), 1)
    return list(items)

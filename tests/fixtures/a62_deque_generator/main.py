import time
from collections import deque

def rows():
    time.sleep(1)
    yield 1

async def run():
    return deque(rows())

import asyncio
import time


def load():
    time.sleep(0.05)


async def preview():
    load()
    await asyncio.sleep(0.03)


asyncio.run(preview())

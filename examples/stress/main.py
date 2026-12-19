import asyncio


async def preview():
    with open(__file__, "rb") as source:
        header = source.readline()
    await asyncio.sleep(0.02)
    return header


asyncio.run(preview())

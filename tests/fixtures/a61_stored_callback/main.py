import time

def block():
    time.sleep(1)

async def run():
    saved = [block]
    saved[0]()

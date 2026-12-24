import asyncio
import time

def block():
    time.sleep(1)

def keep(callback):
    return callback

async def run():
    saved = keep(block)
    saved()

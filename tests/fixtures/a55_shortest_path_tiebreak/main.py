import io
import os
import time

async def handler():
    longer()
    beta()
    alpha()
    time.sleep(1)
    os.listdir(".")
    os.listdir("/")

def helper():
    io.open("example.txt")

def alpha():
    helper()

def beta():
    helper()

def longer():
    alpha()

from io import BytesIO

from asyncssh.sftp import LocalFile


async def read_local(path):
    with open(path, "rb") as file:
        return await LocalFile(file).read(2048, 12)


async def write_local(path):
    with open(path, "r+b", buffering=0) as file:
        return await LocalFile(file).write(b"updated", 12)


async def memory_only():
    await LocalFile(BytesIO(b"data")).read(4, 0)
    await LocalFile(BytesIO()).write(b"data", 0)

from io import BytesIO

from aiobotocore.httpchecksum import AioAwsChunkedWrapper


class AsyncBody:
    async def read(self, size):
        return b""


async def chunk_file(path):
    with open(path, "rb") as source:
        return await AioAwsChunkedWrapper(source).read()


async def chunk_memory():
    return await AioAwsChunkedWrapper(BytesIO(b"sample")).read()


async def chunk_async():
    return await AioAwsChunkedWrapper(AsyncBody()).read()


async def chunk_unknown(body):
    return await AioAwsChunkedWrapper(body).read()

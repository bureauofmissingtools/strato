from io import BytesIO

from httpx._multipart import FileField, MultipartStream


async def upload_headers(path):
    with open(path, "rb") as source:
        return MultipartStream(data={}, files={"upload": source}).get_headers()


async def render_file(path):
    with open(path, "rb") as source:
        part = FileField("upload", source)
        for chunk in part.render_data():
            yield chunk


async def render_memory():
    part = FileField("upload", BytesIO(b"sample"))
    for chunk in part.render_data():
        yield chunk


async def multipart_file(path):
    with open(path, "rb") as source:
        async for chunk in MultipartStream(data={}, files={"upload": source}):
            yield chunk


async def multipart_memory():
    async for chunk in MultipartStream(data={}, files={"upload": BytesIO(b"data")}):
        yield chunk

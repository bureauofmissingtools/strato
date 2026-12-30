import asyncio

from pydantic import BaseModel
from pydantic.v1.tools import parse_file_as, parse_raw_as


class Settings(BaseModel):
    workers: int


async def read_settings(path: str):
    return Settings.parse_file(path)


async def read_settings_offloaded(path: str):
    return await asyncio.to_thread(Settings.parse_file, path)


async def read_ports(path: str):
    return parse_file_as(list[int], path)


async def read_ports_offloaded(path: str):
    return await asyncio.to_thread(parse_file_as, list[int], path)


async def decode_ports(data: bytes):
    return parse_raw_as(list[int], data)

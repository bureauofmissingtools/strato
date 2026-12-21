from storage import save_catalog


async def ingest():
    save_catalog()


async def retry():
    save_catalog()

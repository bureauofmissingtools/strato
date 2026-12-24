import time

class RemoteObject:
    def __str__(self):
        time.sleep(1)
        return "remote"

async def log_status(obj: RemoteObject):
    print(str(obj))

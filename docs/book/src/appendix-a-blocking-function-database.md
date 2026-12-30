# Blocking functions

The 384 general entries come from [the standard library rules](https://github.com/bureauofmissingtools/strato/blob/main/crates/strato_core/src/database.rs) and [the library catalog](./library-overrides.md). Run `strato check --explain-coverage` for reviewed versions. The short hints suggest a starting point. See [complete migrations](./problem-statement-motivation.md) for examples. Implementation aliases can resolve to the same rule. The [configuration](./appendix-d-configuration-schema.md#blocking-rules) can extend or remove entries. Calls to `load_verify_locations` with only in-memory CA data are exempt from the built-in file rule.

For `zipfile.ZipFile`, Strato looks for a filesystem path. An in-memory archive or an unknown stream does not trigger the constructor rule. Extraction has a separate rule. For `ssl.create_default_context`, Strato needs a recognizable path passed as `cafile` or `capath`. A dynamically assembled trust configuration may escape detection.

A worker can open a file and return it to the event loop. A later inline read or close can still block. The same applies to reading a synchronous subprocess pipe after waiting for the child. Strato checks for evidence of a pipe on that stream.

JSON and YAML stream operations require evidence of a file-backed stream. Strato can follow a file opened in binary mode through a helper to a generic read. A cast to a buffered reader alone cannot prove that an in-memory stream supports `peek`.

A synchronous `with` can acquire a primitive lock. Strato reports implicit acquisition when it can trace the lock or its owner to a shared module-level object. Other sharing patterns can be missed. Iterating `concurrent.futures.as_completed` may wait. Reading the result of a future yielded by that iterator does not wait for completion again.

For SQLite, Strato can follow a concrete connection through a direct callback or a setup helper on a known owner. It exempts fixed in-memory version probes and recognized in-memory `query_only` setup. Other SQL can still perform I/O or expensive work on a memory connection.

The rules identify APIs that can block. Strato exempts recognized polling forms such as `q.get(block=False)`, `event.wait(0)`, `lock.acquire(blocking=False)` and `future.result(timeout=0)`. A literal zero in an unrelated parameter, such as the item in `q.put(0)`, is still a potentially blocking call. Explicit custom rules take precedence. File rules cover concrete file types. A `typing.BinaryIO` or `typing.TextIO` annotation alone can also describe an in-memory stream, so Strato skips those abstract receivers. Projects can add custom rules for these types.

An `smtplib` client can resolve the local hostname even when constructed without a remote host. An empty remote host and a supplied non-None `local_hostname` avoid both the connection and the lookup.

Strato also skips `socket.getaddrinfo` with `socket.AI_NUMERICHOST` and either a literal integer port or `None` because it needs no DNS or service-name lookup.

Library rules match the receiver and operation together. For example, `boto3.client.get_object` represents a [client operation](https://docs.aws.amazon.com/boto3/latest/reference/services/s3/client/get_object.html) such as `boto3.client("s3").get_object(...)`. Constructing the client alone does not trigger that rule. The Redis rules cover the synchronous [Redis client](https://redis.io/docs/latest/develop/clients/redis-py/) and exclude `redis.asyncio`.

Strato can resolve [SQLModel sessions](https://sqlmodel.tiangolo.com/tutorial/select/) in `Annotated` parameters, including a dependency alias from another module. It also follows a typed [SQLAlchemy scoped session](https://docs.sqlalchemy.org/en/20/orm/contextual.html#implicit-method-access) through a class variable to the statement it executes. Unresolved receivers and dynamic factories can leave gaps.

[Celery task publishing](https://docs.celeryq.dev/en/stable/userguide/calling.html) can contact a broker synchronously. Strato recognizes `delay` and `apply_async` on tasks with a resolved outermost `@shared_task` or `@app.task` decorator and the default task base. The finding concerns publishing the message. Strato does not trace the task body through a publish call.

## Sleep

| Public name | Suggested fix |
|---|---|
| `time.sleep` | Use asyncio.sleep() |

## Network I/O

| Public name | Suggested fix |
|---|---|
| `boto3.client.copy_object` | Use an async AWS client |
| `boto3.client.delete_object` | Use an async AWS client |
| `boto3.client.download_file` | Use an async AWS client |
| `boto3.client.download_fileobj` | Use an async AWS client |
| `boto3.client.get_object` | Use an async AWS client |
| `boto3.client.head_object` | Use an async AWS client |
| `boto3.client.list_objects_v2` | Use an async AWS client |
| `boto3.client.put_object` | Use an async AWS client |
| `boto3.client.upload_file` | Use an async AWS client |
| `boto3.client.upload_fileobj` | Use an async AWS client |
| `celery.Celery.send_task` | Move Celery publishing to a dedicated worker |
| `celery.Task.apply_async` | Move Celery publishing to a dedicated worker |
| `celery.Task.delay` | Move Celery publishing to a dedicated worker |
| `celery.result.AsyncResult.get` | Use a Celery callback instead of waiting for the result |
| `celery.result.AsyncResult.wait` | Use a Celery callback instead of waiting for the result |
| `http.client.HTTPConnection.connect` | Use aiohttp |
| `http.client.HTTPConnection.getresponse` | Use aiohttp |
| `http.client.HTTPConnection.request` | Use aiohttp |
| `http.client.HTTPResponse.read` | Use aiohttp |
| `http.client.HTTPResponse.readinto` | Use aiohttp |
| `http.client.HTTPResponse.readline` | Use aiohttp |
| `http.client.HTTPResponse.readlines` | Use aiohttp |
| `http.client.HTTPSConnection.connect` | Use aiohttp |
| `http.client.HTTPSConnection.getresponse` | Use aiohttp |
| `http.client.HTTPSConnection.request` | Use aiohttp |
| `httpx.Client.delete` | Use httpx.AsyncClient |
| `httpx.Client.get` | Use httpx.AsyncClient |
| `httpx.Client.head` | Use httpx.AsyncClient |
| `httpx.Client.options` | Use httpx.AsyncClient |
| `httpx.Client.patch` | Use httpx.AsyncClient |
| `httpx.Client.post` | Use httpx.AsyncClient |
| `httpx.Client.put` | Use httpx.AsyncClient |
| `httpx.Client.request` | Use httpx.AsyncClient |
| `httpx.Client.send` | Use httpx.AsyncClient |
| `httpx.delete` | Use httpx.AsyncClient |
| `httpx.get` | Use httpx.AsyncClient |
| `httpx.head` | Use httpx.AsyncClient |
| `httpx.options` | Use httpx.AsyncClient |
| `httpx.patch` | Use httpx.AsyncClient |
| `httpx.post` | Use httpx.AsyncClient |
| `httpx.put` | Use httpx.AsyncClient |
| `httpx.request` | Use httpx.AsyncClient |
| `redis.Redis.blpop` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.brpop` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.delete` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.execute_command` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.exists` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.expire` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.get` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.hget` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.hgetall` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.hset` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.incr` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.keys` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.llen` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.lpush` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.mget` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.mset` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.ping` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.publish` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.rpush` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.scan` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.set` | Use redis.asyncio.Redis and await the command |
| `redis.Redis.setex` | Use redis.asyncio.Redis and await the command |
| `requests.Session.delete` | Use aiohttp.ClientSession |
| `requests.Session.get` | Use aiohttp.ClientSession |
| `requests.Session.head` | Use aiohttp.ClientSession |
| `requests.Session.options` | Use aiohttp.ClientSession |
| `requests.Session.patch` | Use aiohttp.ClientSession |
| `requests.Session.post` | Use aiohttp.ClientSession |
| `requests.Session.put` | Use aiohttp.ClientSession |
| `requests.Session.request` | Use aiohttp.ClientSession |
| `requests.Session.send` | Use aiohttp.ClientSession |
| `requests.delete` | Use aiohttp or httpx.AsyncClient |
| `requests.get` | Use aiohttp or httpx.AsyncClient |
| `requests.head` | Use aiohttp or httpx.AsyncClient |
| `requests.options` | Use aiohttp or httpx.AsyncClient |
| `requests.patch` | Use aiohttp or httpx.AsyncClient |
| `requests.post` | Use aiohttp or httpx.AsyncClient |
| `requests.put` | Use aiohttp or httpx.AsyncClient |
| `requests.request` | Use aiohttp or httpx.AsyncClient |
| `smtplib.LMTP.connect` | Offload the SMTP session with asyncio.to_thread() |
| `smtplib.LMTP` | Offload the SMTP session with asyncio.to_thread() |
| `smtplib.SMTP.connect` | Offload the SMTP session with asyncio.to_thread() |
| `smtplib.SMTP.login` | Offload the SMTP session with asyncio.to_thread() |
| `smtplib.SMTP.quit` | Offload the SMTP session with asyncio.to_thread() |
| `smtplib.SMTP.send_message` | Offload the SMTP session with asyncio.to_thread() |
| `smtplib.SMTP.sendmail` | Offload the SMTP session with asyncio.to_thread() |
| `smtplib.SMTP.starttls` | Offload the SMTP session with asyncio.to_thread() |
| `smtplib.SMTP_SSL` | Offload the SMTP session with asyncio.to_thread() |
| `smtplib.SMTP` | Offload the SMTP session with asyncio.to_thread() |
| `socket.create_connection` | Use asyncio.open_connection() |
| `socket.getaddrinfo` | Use loop.getaddrinfo(), loop.getnameinfo() or offload DNS lookup |
| `socket.getfqdn` | Use loop.getaddrinfo(), loop.getnameinfo() or offload DNS lookup |
| `socket.gethostbyaddr` | Use loop.getaddrinfo(), loop.getnameinfo() or offload DNS lookup |
| `socket.gethostbyname` | Use loop.getaddrinfo(), loop.getnameinfo() or offload DNS lookup |
| `socket.gethostbyname_ex` | Use loop.getaddrinfo(), loop.getnameinfo() or offload DNS lookup |
| `socket.getnameinfo` | Use loop.getaddrinfo(), loop.getnameinfo() or offload DNS lookup |
| `socket.socket.accept` | Use asyncio.start_server() |
| `socket.socket.connect` | Use asyncio streams |
| `socket.socket.connect_ex` | Use asyncio streams |
| `socket.socket.recv` | Use asyncio streams |
| `socket.socket.recv_into` | Use asyncio streams |
| `socket.socket.recvfrom` | Use asyncio datagram |
| `socket.socket.recvfrom_into` | Use asyncio streams |
| `socket.socket.recvmsg` | Use asyncio streams |
| `socket.socket.recvmsg_into` | Use asyncio streams |
| `socket.socket.send` | Use asyncio streams |
| `socket.socket.sendall` | Use asyncio streams |
| `socket.socket.sendfile` | Use asyncio streams |
| `socket.socket.sendmsg` | Use asyncio streams |
| `socket.socket.sendto` | Use asyncio streams |
| `urllib.request.OpenerDirector.open` | Use aiohttp or httpx.AsyncClient |
| `urllib.request.urlopen` | Use aiohttp |
| `urllib.request.urlretrieve` | Use aiohttp |
| `websocket.WebSocket.close` | Use an async WebSocket client or offload the entire connection lifecycle |
| `websocket.WebSocket.connect` | Use an async WebSocket client or offload the entire connection lifecycle |

## File I/O

| Public name | Suggested fix |
|---|---|
| `builtins.open` | Use aiofiles.open() |
| `codecs.open` | Offload opening and using the encoded file to a worker thread |
| `dagster_shared.yaml_utils.load_yaml_from_globs` | Offload YAML file discovery and loading |
| `dask.utils.tmpfile` | Offload temporary file management |
| `glob.glob` | Use run_in_executor |
| `glob.iglob` | Use run_in_executor |
| `importlib.machinery.SourceFileLoader.exec_module` | Load the module before starting the event loop or offload the import |
| `importlib.reload` | Reload modules outside the event loop |
| `io.BufferedRandom.flush` | Offload the file operation |
| `io.BufferedRandom.read` | Offload the file operation |
| `io.BufferedRandom.readinto` | Offload the file operation |
| `io.BufferedRandom.readline` | Offload the file operation |
| `io.BufferedRandom.readlines` | Offload the file operation |
| `io.BufferedRandom.seek` | Offload the file operation |
| `io.BufferedRandom.write` | Offload the file operation |
| `io.BufferedRandom.writelines` | Offload the file operation |
| `io.BufferedReader.close` | Offload the file operation |
| `io.BufferedReader.peek` | Offload the file operation |
| `io.BufferedReader.read` | Offload the file operation |
| `io.BufferedReader.readinto` | Offload the file operation |
| `io.BufferedReader.readline` | Offload the file operation |
| `io.BufferedReader.readlines` | Offload the file operation |
| `io.BufferedReader.seek` | Offload the file operation |
| `io.BufferedWriter.flush` | Offload the file operation |
| `io.BufferedWriter.seek` | Offload the file operation |
| `io.BufferedWriter.write` | Offload the file operation |
| `io.BufferedWriter.writelines` | Offload the file operation |
| `io.FileIO` | Offload the file operation |
| `io.FileIO.flush` | Offload the file operation |
| `io.FileIO.read` | Offload the file operation |
| `io.FileIO.readinto` | Offload the file operation |
| `io.FileIO.readline` | Offload the file operation |
| `io.FileIO.readlines` | Offload the file operation |
| `io.FileIO.seek` | Offload the file operation |
| `io.FileIO.write` | Offload the file operation |
| `io.FileIO.writelines` | Offload the file operation |
| `io.TextIOWrapper.flush` | Offload the file operation |
| `io.TextIOWrapper.read` | Offload the file operation |
| `io.TextIOWrapper.readline` | Offload the file operation |
| `io.TextIOWrapper.readlines` | Offload the file operation |
| `io.TextIOWrapper.seek` | Offload the file operation |
| `io.TextIOWrapper.write` | Offload the file operation |
| `io.TextIOWrapper.writelines` | Offload the file operation |
| `io.open` | Use aiofiles.open() |
| `json.dump` | Offload the file operation |
| `json.load` | Offload the file operation |
| `mailbox.Maildir.add` | Offload the mailbox write |
| `os.DirEntry.stat` | Use run_in_executor |
| `os.access` | Use run_in_executor |
| `os.chdir` | Use run_in_executor |
| `os.chmod` | Use run_in_executor |
| `os.chown` | Use run_in_executor |
| `os.fdatasync` | Use run_in_executor |
| `os.fdopen` | Use aiofiles |
| `os.fstat` | Use run_in_executor |
| `os.fstatvfs` | Use run_in_executor |
| `os.fsync` | Use run_in_executor |
| `os.ftruncate` | Use run_in_executor |
| `os.fwalk` | Use run_in_executor |
| `os.link` | Use run_in_executor |
| `os.listdir` | Use run_in_executor |
| `os.lstat` | Use run_in_executor |
| `os.makedirs` | Use run_in_executor |
| `os.mkdir` | Use run_in_executor |
| `os.open` | Use run_in_executor |
| `os.path.exists` | Use run_in_executor |
| `os.path.getatime` | Use run_in_executor |
| `os.path.getctime` | Use run_in_executor |
| `os.path.getmtime` | Use run_in_executor |
| `os.path.getsize` | Use run_in_executor |
| `os.path.isdir` | Use run_in_executor |
| `os.path.isfile` | Use run_in_executor |
| `os.path.islink` | Use run_in_executor |
| `os.path.ismount` | Use run_in_executor |
| `os.path.lexists` | Use run_in_executor |
| `os.path.realpath` | Use run_in_executor |
| `os.path.samefile` | Use run_in_executor |
| `os.pread` | Use run_in_executor |
| `os.pwrite` | Use run_in_executor |
| `os.read` | Use aiofiles or run_in_executor |
| `os.readlink` | Use run_in_executor |
| `os.readv` | Use run_in_executor |
| `os.remove` | Use run_in_executor |
| `os.removedirs` | Use run_in_executor |
| `os.rename` | Use run_in_executor |
| `os.renames` | Use run_in_executor |
| `os.replace` | Use run_in_executor |
| `os.rmdir` | Use run_in_executor |
| `os.scandir` | Use run_in_executor |
| `os.stat` | Use run_in_executor |
| `os.statvfs` | Use run_in_executor |
| `os.symlink` | Use run_in_executor |
| `os.truncate` | Use run_in_executor |
| `os.unlink` | Use run_in_executor |
| `os.utime` | Use run_in_executor |
| `os.walk` | Use run_in_executor |
| `os.write` | Use aiofiles or run_in_executor |
| `os.writev` | Use run_in_executor |
| `pathlib.Path.chmod` | Use run_in_executor |
| `pathlib.Path.exists` | Use run_in_executor |
| `pathlib.Path.glob` | Use run_in_executor |
| `pathlib.Path.hardlink_to` | Use run_in_executor |
| `pathlib.Path.is_dir` | Use run_in_executor |
| `pathlib.Path.is_file` | Use run_in_executor |
| `pathlib.Path.is_mount` | Use run_in_executor |
| `pathlib.Path.is_symlink` | Use run_in_executor |
| `pathlib.Path.iterdir` | Use run_in_executor |
| `pathlib.Path.lchmod` | Use run_in_executor |
| `pathlib.Path.lstat` | Use run_in_executor |
| `pathlib.Path.mkdir` | Use run_in_executor |
| `pathlib.Path.open` | Use aiofiles.open() |
| `pathlib.Path.read_bytes` | Use aiofiles |
| `pathlib.Path.read_text` | Use aiofiles |
| `pathlib.Path.readlink` | Use run_in_executor |
| `pathlib.Path.rename` | Use run_in_executor |
| `pathlib.Path.replace` | Use run_in_executor |
| `pathlib.Path.resolve` | Use run_in_executor |
| `pathlib.Path.rglob` | Use run_in_executor |
| `pathlib.Path.rmdir` | Use run_in_executor |
| `pathlib.Path.samefile` | Use run_in_executor |
| `pathlib.Path.stat` | Use run_in_executor |
| `pathlib.Path.symlink_to` | Use run_in_executor |
| `pathlib.Path.touch` | Use run_in_executor |
| `pathlib.Path.unlink` | Use run_in_executor |
| `pathlib.Path.walk` | Use run_in_executor |
| `pathlib.Path.write_bytes` | Use aiofiles |
| `pathlib.Path.write_text` | Use aiofiles |
| `shutil.chown` | Use run_in_executor |
| `shutil.copy` | Use run_in_executor |
| `shutil.copy2` | Use run_in_executor |
| `shutil.copyfile` | Use run_in_executor |
| `shutil.copyfileobj` | Use run_in_executor |
| `shutil.copymode` | Use run_in_executor |
| `shutil.copystat` | Use run_in_executor |
| `shutil.copytree` | Use run_in_executor |
| `shutil.disk_usage` | Use run_in_executor |
| `shutil.make_archive` | Use run_in_executor |
| `shutil.move` | Use run_in_executor |
| `shutil.rmtree` | Use run_in_executor |
| `shutil.unpack_archive` | Use run_in_executor |
| `shutil.which` | Use run_in_executor |
| `ssl.SSLContext.load_cert_chain` | Load certificates before starting the event loop or offload the file access |
| `ssl.SSLContext.load_verify_locations` | Load CA files before starting the event loop or offload the file access |
| `ssl.create_default_context` | Create the TLS context before starting the event loop or offload certificate loading |
| `tempfile.NamedTemporaryFile` | Offload file creation and access |
| `tempfile.TemporaryDirectory` | Offload file creation and access |
| `tempfile.TemporaryFile` | Offload file creation and access |
| `tempfile._TemporaryFileWrapper.close` | Offload the file operation |
| `tempfile._TemporaryFileWrapper.flush` | Offload the file operation |
| `tempfile._TemporaryFileWrapper.write` | Offload the file operation |
| `tempfile.mkdtemp` | Offload file creation and access |
| `tempfile.mkstemp` | Offload file creation and access |
| `yaml.dump` | Offload the file operation |
| `yaml.load` | Offload the file operation |
| `yaml.safe_dump` | Offload the file operation |
| `yaml.safe_load` | Offload the file operation |
| `zipfile.ZipFile` | Offload opening the archive |
| `zipfile.ZipFile.extract` | Offload archive extraction |
| `zipfile.ZipFile.extractall` | Offload archive extraction |

## Subprocess

| Public name | Suggested fix |
|---|---|
| `dagster_shared.ipc.open_ipc_subprocess` | Start the subprocess outside the event loop |
| `os.popen` | Use asyncio.create_subprocess_shell() |
| `os.system` | Use asyncio.create_subprocess_shell() |
| `os.wait` | Wait for the child process asynchronously |
| `os.wait3` | Wait for the child process asynchronously |
| `os.wait4` | Wait for the child process asynchronously |
| `os.waitid` | Wait for the child process asynchronously |
| `os.waitpid` | Wait for the child process asynchronously |
| `subprocess.Popen` | Use asyncio.create_subprocess_exec() |
| `subprocess.Popen.communicate` | Use an asyncio subprocess and await process.communicate() |
| `subprocess.Popen.wait` | Use an asyncio subprocess and await process.wait() |
| `subprocess.call` | Use asyncio.create_subprocess_exec() |
| `subprocess.check_call` | Use asyncio.create_subprocess_exec() |
| `subprocess.check_output` | Use asyncio.create_subprocess_exec() |
| `subprocess.getoutput` | Use asyncio.create_subprocess_exec() |
| `subprocess.getstatusoutput` | Use asyncio.create_subprocess_exec() |
| `subprocess.run` | Use asyncio.create_subprocess_exec() |

## Database

| Public name | Suggested fix |
|---|---|
| `django.db.models.Model.delete` | Use the async model method |
| `django.db.models.Model.refresh_from_db` | Use the async model method |
| `django.db.models.Model.save` | Use the async model method |
| `django.db.models.QuerySet.aggregate` | Use the async QuerySet method |
| `django.db.models.QuerySet.bulk_create` | Use the async QuerySet method |
| `django.db.models.QuerySet.bulk_update` | Use the async QuerySet method |
| `django.db.models.QuerySet.count` | Use the async QuerySet method |
| `django.db.models.QuerySet.create` | Use the async QuerySet method |
| `django.db.models.QuerySet.delete` | Use the async QuerySet method |
| `django.db.models.QuerySet.exists` | Use the async QuerySet method |
| `django.db.models.QuerySet.first` | Use the async QuerySet method |
| `django.db.models.QuerySet.get` | Use the async QuerySet method |
| `django.db.models.QuerySet.get_or_create` | Use the async QuerySet method |
| `django.db.models.QuerySet.last` | Use the async QuerySet method |
| `django.db.models.QuerySet.update` | Use the async QuerySet method |
| `django.db.models.QuerySet.update_or_create` | Use the async QuerySet method |
| `psycopg2.connect` | Use asyncpg |
| `pymysql.connect` | Use aiomysql |
| `sqlalchemy.engine.Connection.commit` | Use SQLAlchemy AsyncConnection with an async driver |
| `sqlalchemy.engine.Connection.exec_driver_sql` | Use SQLAlchemy AsyncConnection with an async driver |
| `sqlalchemy.engine.Connection.execute` | Use SQLAlchemy AsyncConnection with an async driver |
| `sqlalchemy.engine.Connection.rollback` | Use SQLAlchemy AsyncConnection with an async driver |
| `sqlalchemy.engine.Connection.scalar` | Use SQLAlchemy AsyncConnection with an async driver |
| `sqlalchemy.engine.Connection.scalars` | Use SQLAlchemy AsyncConnection with an async driver |
| `sqlalchemy.engine.Engine.connect` | Use SQLAlchemy create_async_engine with an async driver |
| `sqlalchemy.engine.Engine.raw_connection` | Use SQLAlchemy create_async_engine with an async driver |
| `sqlalchemy.orm.Session.commit` | Use SQLAlchemy AsyncSession with an async driver |
| `sqlalchemy.orm.Session.execute` | Use SQLAlchemy AsyncSession with an async driver |
| `sqlalchemy.orm.Session.flush` | Use SQLAlchemy AsyncSession with an async driver |
| `sqlalchemy.orm.Session.get` | Use SQLAlchemy AsyncSession with an async driver |
| `sqlalchemy.orm.Session.refresh` | Use SQLAlchemy AsyncSession with an async driver |
| `sqlalchemy.orm.Session.rollback` | Use SQLAlchemy AsyncSession with an async driver |
| `sqlalchemy.orm.Session.scalar` | Use SQLAlchemy AsyncSession with an async driver |
| `sqlalchemy.orm.Session.scalars` | Use SQLAlchemy AsyncSession with an async driver |
| `sqlalchemy.orm.scoped_session.execute` | Use an async SQLAlchemy session with an async driver |
| `sqlalchemy.orm.scoped_session.scalar` | Use an async SQLAlchemy session with an async driver |
| `sqlalchemy.orm.scoped_session.scalars` | Use an async SQLAlchemy session with an async driver |
| `sqlite3.Connection.commit` | Use aiosqlite |
| `sqlite3.Connection.execute` | Use aiosqlite |
| `sqlite3.Connection.executemany` | Use aiosqlite |
| `sqlite3.Connection.executescript` | Use aiosqlite |
| `sqlite3.Connection.rollback` | Use aiosqlite |
| `sqlite3.Cursor.execute` | Use aiosqlite |
| `sqlite3.Cursor.executemany` | Use aiosqlite |
| `sqlite3.Cursor.executescript` | Use aiosqlite |
| `sqlite3.Cursor.fetchall` | Use aiosqlite |
| `sqlite3.Cursor.fetchmany` | Use aiosqlite |
| `sqlite3.Cursor.fetchone` | Use aiosqlite |
| `sqlite3.connect` | Use aiosqlite |
| `sqlmodel.Session.commit` | Use an async SQLModel session |
| `sqlmodel.Session.exec` | Use an async SQLModel session |
| `sqlmodel.Session.execute` | Use an async SQLModel session |
| `sqlmodel.Session.flush` | Use an async SQLModel session |
| `sqlmodel.Session.get` | Use an async SQLModel session |
| `sqlmodel.Session.refresh` | Use an async SQLModel session |
| `sqlmodel.Session.rollback` | Use an async SQLModel session |
| `sqlmodel.Session.scalar` | Use an async SQLModel session |
| `sqlmodel.Session.scalars` | Use an async SQLModel session |

## User Input

| Public name | Suggested fix |
|---|---|
| `builtins.input` | Use async input library or run_in_executor |

## Other

| Public name | Suggested fix |
|---|---|
| `concurrent.futures.Future.exception` | Use await asyncio.wrap_future(future) |
| `concurrent.futures.Future.result` | Use await asyncio.wrap_future(future) |
| `concurrent.futures.as_completed` | Await wrapped futures with asyncio.wait |
| `concurrent.futures.wait` | Await wrapped futures with asyncio.wait |
| `grp.getgrgid` | Offload the group lookup |
| `grp.getgrnam` | Offload the group lookup |
| `oscrypto.asymmetric.generate_pair` | Offload key generation |
| `pwd.getpwnam` | Offload the user account lookup |
| `pwd.getpwuid` | Offload the user account lookup |
| `queue.LifoQueue.get` | Use asyncio.Queue for async coordination |
| `queue.LifoQueue.join` | Use asyncio.Queue for async coordination |
| `queue.LifoQueue.put` | Use asyncio.Queue for async coordination |
| `queue.PriorityQueue.get` | Use asyncio.Queue for async coordination |
| `queue.PriorityQueue.join` | Use asyncio.Queue for async coordination |
| `queue.PriorityQueue.put` | Use asyncio.Queue for async coordination |
| `queue.Queue.get` | Use asyncio.Queue for async coordination |
| `queue.Queue.join` | Use asyncio.Queue for async coordination |
| `queue.Queue.put` | Use asyncio.Queue for async coordination |
| `queue.SimpleQueue.get` | Use asyncio.Queue for async coordination |
| `select.select` | Use asyncio event loop I/O callbacks |
| `selectors.BaseSelector.select` | Use asyncio event loop I/O callbacks |
| `threading.Barrier.wait` | Use asyncio.Barrier where available |
| `threading.BoundedSemaphore.acquire` | Use asyncio.Lock or asyncio.Semaphore |
| `threading.Condition.acquire` | Use asyncio.Condition |
| `threading.Condition.wait` | Use asyncio.Condition |
| `threading.Condition.wait_for` | Use asyncio.Condition |
| `threading.Event.wait` | Use asyncio.Event for async coordination |
| `threading.Lock.acquire` | Use asyncio.Lock or asyncio.Semaphore |
| `threading.RLock.acquire` | Use asyncio.Lock or asyncio.Semaphore |
| `threading.Semaphore.acquire` | Use asyncio.Lock or asyncio.Semaphore |
| `threading.Thread.join` | Offload the thread join or use asyncio tasks |

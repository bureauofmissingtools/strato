# Appendix A: Blocking Function Database (Complete)

These 99 public names are the built-in entries from `strato_core/src/database.rs`. Implementation aliases can resolve to the same rule. The [configuration](./blocking-function-database-annotations.md#user-configuration) can extend or remove entries. Calls to `load_verify_locations` with only in-memory CA data are exempt from the built-in file rule.

### Sleep

| Public name | Suggested fix |
|---|---|
| `time.sleep` | Use asyncio.sleep() |

### Network I/O

| Public name | Suggested fix |
|---|---|
| `http.client.HTTPConnection.request` | Use aiohttp |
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
| `socket.create_connection` | Use asyncio.open_connection() |
| `socket.socket.accept` | Use asyncio.start_server() |
| `socket.socket.connect` | Use asyncio streams |
| `socket.socket.recv` | Use asyncio streams |
| `socket.socket.recvfrom` | Use asyncio datagram |
| `socket.socket.send` | Use asyncio streams |
| `socket.socket.sendall` | Use asyncio streams |
| `urllib.request.urlopen` | Use aiohttp |

### File I/O

| Public name | Suggested fix |
|---|---|
| `builtins.open` | Use aiofiles.open() |
| `glob.glob` | Use run_in_executor |
| `glob.iglob` | Use run_in_executor |
| `io.open` | Use aiofiles.open() |
| `os.fdopen` | Use aiofiles |
| `os.fstat` | Use run_in_executor |
| `os.listdir` | Use run_in_executor |
| `os.path.exists` | Use run_in_executor |
| `os.path.isdir` | Use run_in_executor |
| `os.path.isfile` | Use run_in_executor |
| `os.read` | Use aiofiles or run_in_executor |
| `os.remove` | Use run_in_executor |
| `os.scandir` | Use run_in_executor |
| `os.stat` | Use run_in_executor |
| `os.write` | Use aiofiles or run_in_executor |
| `pathlib.Path.exists` | Use run_in_executor |
| `pathlib.Path.is_dir` | Use run_in_executor |
| `pathlib.Path.is_file` | Use run_in_executor |
| `pathlib.Path.open` | Use aiofiles.open() |
| `pathlib.Path.read_bytes` | Use aiofiles |
| `pathlib.Path.read_text` | Use aiofiles |
| `pathlib.Path.stat` | Use run_in_executor |
| `pathlib.Path.write_bytes` | Use aiofiles |
| `pathlib.Path.write_text` | Use aiofiles |
| `shutil.copy` | Use run_in_executor |
| `shutil.copytree` | Use run_in_executor |
| `shutil.move` | Use run_in_executor |
| `shutil.rmtree` | Use run_in_executor |
| `ssl.SSLContext.load_cert_chain` | Load certificates before starting the event loop or offload the file access |
| `ssl.SSLContext.load_verify_locations` | Load CA files before starting the event loop or offload the file access |

### Subprocess

| Public name | Suggested fix |
|---|---|
| `os.popen` | Use asyncio.create_subprocess_shell() |
| `os.system` | Use asyncio.create_subprocess_shell() |
| `subprocess.Popen.communicate` | Use asyncio.create_subprocess_exec() |
| `subprocess.Popen.wait` | Use asyncio.create_subprocess_exec() |
| `subprocess.call` | Use asyncio.create_subprocess_exec() |
| `subprocess.check_call` | Use asyncio.create_subprocess_exec() |
| `subprocess.check_output` | Use asyncio.create_subprocess_exec() |
| `subprocess.run` | Use asyncio.create_subprocess_exec() |

### Database

| Public name | Suggested fix |
|---|---|
| `psycopg2.connect` | Use asyncpg |
| `pymysql.connect` | Use aiomysql |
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

### User Input

| Public name | Suggested fix |
|---|---|
| `builtins.input` | Use async input library or run_in_executor |

### Other

| Public name | Suggested fix |
|---|---|
| `threading.Event.wait` | Use asyncio.Event for async coordination |

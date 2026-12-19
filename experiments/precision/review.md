# Review notes for the pinned source files

Line numbers refer to the original wheels in [wheels.txt](wheels.txt). We judge whether a reported operation can run synchronously on the indicated route under ordinary package use. We assume standard library behavior, normal package imports, unmodified classes and no monkey-patching. A possible operation may be fast or rare in practice.

| Ledger category | Expanded rows | Judgment |
|---|---:|---|
| `guard` | 36 | A caller or branch fact rules out the reported path under the assumptions below. Tested by supplying that fact. |
| `import` | 78 | A normal repeated import skips an already initialized module. |
| `offload` | 3 | A decorator moves work off the event loop. |
| `queue` | 3 | Capacity waiting looks infeasible, but lock contention remains possible. |
| `keep` | 60 | A plausible blocking path exists. |
| **Total reviewed** | **180** | **188 additional AsyncSSH rows remain unreviewed.** |

## Branch facts tested

**AsyncSSH** · `asyncssh/sftp.py`. The six SFTPClient methods pass their destination to `_begin_copy` at 4527, 4638, 4753, 4776, 4799 and 4823. It reaches `_copy` unchanged at 4413 and through recursion at 4260. Three `isinstance(dstfs, LocalFS)` checks at 4233, 4275 and 4290 guard all eight reported routes per method. The directory, symlink and regular-file branches reach `realpath` at 671 via six intervention sites. Symlink handling also reaches `lexists` at 742 and 745. These alternatives need different inputs and may involve recursion.

* `get` and `mget` pass `local_fs`, constructed at 8769. Keep all 16 rows.
* `put`, `mput`, `copy` and `mcopy` pass `self`. An ordinary SFTPClient (4057) is separate from LocalFS (8665). Remove 32 rows in this scenario. A multiple-inheritance subclass could invalidate that assumption. An automated rule needs proof about the receiver.
* For 742 and 745 the grouped representative changed from `copy` to `get`. Each group dropped from six paths to two. At 671 the full group also has nine server paths outside this review.

**discord.py** · `discord/asset.py` 174 and `discord/message.py` 413 construct a fresh `io.BytesIO` and pass it to `File`. It satisfies the `io.IOBase` test at `discord/file.py` 90, excluding the filename branch at 97. Remove both rows. In contrast, the two `save` methods accept paths and can reach `open` and `write` at 126–127 and 316–317. Keep all four. [Runtime probe](check_discord.py) checks the constructor with both argument kinds.

**aiobotocore** · `aiobotocore/httpxsession.py` 328 calls the synchronous helper only when the condition at 319 is false. Under stable receiver state and ordinary bool/string/SSLContext values, verification is falsey and the proxy dictionary built at 307 is empty. The branch at 208 cannot load a certificate at 214. The comprehension at 290–294 cannot call the proxy builder that reaches 268. Remove both paths under those assumptions. The separate worker dispatch at 323 is outside this test. The experiment uses static analysis of disposable copies and makes no changes to live TLS settings. Inferring these facts automatically would also require reasoning about mutation and empty iterables.

## Other explanations and controls

**fsspec** · `fsspec/__init__.py` 4 loads `core.py`, which imports `config` at 20. By the time these async APIs run normally, `config.py` 130 has already called `set_conf_files`. Each of 26 routes reaches three sites (81, 83, 93) through the graph's module initialization edge. Even the local import at `asyn.py` 286 hits the already loaded module. Mark all 78 as repeat-import noise under normal loading. Explicit reloads, unusual loaders or calls during partial initialization would need separate treatment. This accounts for six grouped reports including three from `HTTPFileSystem.open_async`. No import suppression was tested.

Retain the other 28 fsspec paths.

* Local path checks and directory creation in `asyn.py` 722, 808, `implementations/local.py` 151 via 701 and 789 of `asyn.py`, and `implementations/reference.py` 864 give five.
* Cross-filesystem copies in `generic.py` can create and remove a temporary directory at 354 and 370 from both callers. File cleanup at 388 gives a fifth.
* Cache lookups at `implementations/cached.py` 771 and 811 can each reach 198, 200, 236 and `cache_metadata.py` 51, 108, 142 depending on cache mode, expiry and contents. Those twelve plus the file open and read at 777 and 781 give fourteen.
* File-backed HTTP transfers reach `implementations/http.py` 271, 303, 837 and 839, giving four.

**asgiref** · `asgiref/wsgi.py` 56 awaits a method decorated at 149 with `sync_to_async`. The worker dispatch in `sync.py` 609 puts `current_thread_executor.py` 80 and `sync.py` 395, 405 on the worker side of this route. Classify all three as offload modeling gaps.

**aiortc** · `aiortc/rtcrtpreceiver.py` 301 constructs an unbounded queue. Its three `put` paths at 619 and 737 cannot wait for free slots, but CPython 3.12 still acquires a mutex. Leave these three ambiguous. The two stop paths can join a running decoder at 738. `contrib/signaling.py` 204 unlinks the socket under Python 3.12. Keep those three.

**aioftp** · `aioftp/pathio.py` 494, 498, 502, 506, 510, 514, 533, 545 and 580 perform synchronous filesystem calls. The exception decorator at 114–139 awaits its wrapped coroutine directly. The separate AsyncPathIO implementation uses a different decorator. Keep all nine PathIO rows.

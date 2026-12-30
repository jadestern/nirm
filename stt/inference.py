"""Private, per-user ASR process. Only one model invocation runs at a time."""

import asyncio
from collections import deque
import fcntl
import itertools
import json
import os
import sys
import time

import numpy as np

from .generation import Incomplete
from .inference_client import (
    HEADER,
    MAX_JSON,
    MAX_SAMPLES,
    check_peer,
    identity,
    packet,
    runtime,
)
from .worker import load


class Scheduler:
    def __init__(self, infer):
        self.infer = infer
        self.mic, self.pcm, self.preview = deque(), deque(), deque()
        self.finals = 0
        self.next_pcm = False
        self.wake = asyncio.Event()

    async def submit(self, reader, fields, samples):
        final = fields["kind"] == "final"
        if final:
            if self.finals >= 8:
                return dict(error="overload")
            self.finals += 1
            jobs = self.mic if fields["mic"] else self.pcm
        else:
            if self.finals or len(self.preview) >= 2:
                return dict(error="overload")
            jobs = self.preview
        future = asyncio.get_running_loop().create_future()
        jobs.append((reader, fields["terms"], samples, future))
        self.wake.set()
        return await future

    async def run(self):
        while True:
            await self.wake.wait()
            if self.mic and not (self.pcm and self.next_pcm):
                jobs = self.mic
            elif self.pcm:
                jobs = self.pcm
            else:
                jobs = self.preview
            if jobs is not self.preview:
                self.next_pcm = jobs is self.mic
            await self.execute(*jobs.popleft())
            if jobs is not self.preview:
                self.finals -= 1
            if not (self.mic or self.pcm or self.preview):
                self.wake.clear()

    async def execute(self, reader, terms, samples, future):
        if reader.at_eof():
            result = dict(error="cancelled")
        else:
            try:
                text = await asyncio.to_thread(
                    self.infer, samples, boost=bool(terms), phrases=terms
                )
                result = dict(text=text)
            except Incomplete:
                result = dict(error="incomplete")
            except Exception:
                result = dict(error="inference")
        if not future.done():
            future.set_result(result)


class Engine:
    def __init__(self, infer, profile):
        self.scheduler = Scheduler(infer)
        self.profile = profile
        self.ids = itertools.count(1)
        self.empty = asyncio.Event()
        self.empty.set()
        self.clients = 0
        self.last_empty = time.monotonic()

    async def request(self, reader, writer, number):
        size, count = HEADER.unpack(await reader.readexactly(HEADER.size))
        if not 0 < size <= MAX_JSON or not 0 < count <= MAX_SAMPLES:
            raise ValueError
        async with asyncio.timeout(5):
            fields = json.loads(await reader.readexactly(size))
            if (
                fields["key"][0] != number
                or fields["kind"] not in ("final", "preview")
                or type(fields["mic"]) is not bool
                or not isinstance(fields["terms"], dict)
            ):
                raise ValueError
            samples = np.frombuffer(await reader.readexactly(count * 4), "<f4")
        result = await self.scheduler.submit(reader, fields, samples)
        writer.write(packet(dict(key=fields["key"], **result)))
        await writer.drain()

    async def handle(self, reader, writer):
        self.clients += 1
        self.empty.clear()
        try:
            check_peer(writer.get_extra_info("socket"))
            number = next(self.ids)
            writer.write(packet(dict(engine=self.profile, id=number)))
            await writer.drain()
            while True:
                await self.request(reader, writer, number)
        except (
            asyncio.IncompleteReadError,
            OSError,
            ValueError,
            KeyError,
            IndexError,
            TypeError,
        ):
            pass
        finally:
            writer.close()
            self.clients -= 1
            if not self.clients:
                self.last_empty = time.monotonic()
                self.empty.set()

    async def serve(self, path, idle=30):
        path.unlink(missing_ok=True)
        server = await asyncio.start_unix_server(self.handle, path=path)
        worker = asyncio.create_task(self.scheduler.run())
        try:
            async with server:
                while True:
                    await self.empty.wait()
                    delay = self.last_empty + idle - time.monotonic()
                    if delay > 0:
                        await asyncio.sleep(delay)
                    elif self.empty.is_set():
                        break
        finally:
            path.unlink(missing_ok=True)
            worker.cancel()
            await asyncio.gather(worker, return_exceptions=True)


if __name__ == "__main__":
    fd = int(sys.argv[1])
    if not os.path.samestat(os.fstat(fd), (runtime() / "engine.lock").stat()):
        raise RuntimeError("Invalid engine lock")
    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    os.set_inheritable(fd, False)
    os.umask(0o077)
    profile = identity()
    infer = load({}, revision=profile["revision"])
    infer(np.zeros(16000, np.float32))
    asyncio.run(Engine(infer, profile).serve(runtime() / "asr.sock"))

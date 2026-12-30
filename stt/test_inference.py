import asyncio
import os
from pathlib import Path
import socket
import tempfile
import unittest
from unittest.mock import patch

import numpy as np

from .inference import Engine, Scheduler
from .inference_client import (
    Connection,
    HEADER,
    MAX_SAMPLES,
    packet,
    runtime,
    identity,
    engine_env,
)


class CpuProfileTests(unittest.TestCase):
    @patch.dict(
        os.environ, CUDA_VISIBLE_DEVICES="1", OMP_NUM_THREADS="32", MKL_NUM_THREADS="8"
    )
    def test_same_cpu_profile_for_both_clients(self):
        from .worker import MODEL_REVISION

        with patch(
            "huggingface_hub.try_to_load_from_cache", return_value=__file__
        ) as cache:
            profile = identity()
            self.assertEqual(profile["model"], "CohereLabs/cohere-transcribe-2.0-nano")
            self.assertEqual(profile["revision"], MODEL_REVISION)
            self.assertEqual((profile["device"], profile["dtype"]), ("cpu", "fp32"))
            cache.assert_any_call(
                profile["model"], "model.safetensors", revision=MODEL_REVISION
            )
            with patch.dict(os.environ, CUDA_VISIBLE_DEVICES=""):
                self.assertEqual(identity(), profile)
        env = engine_env()
        self.assertEqual(env["CUDA_VISIBLE_DEVICES"], "")
        self.assertEqual(env["HF_HUB_OFFLINE"], "1")
        self.assertEqual((env["OMP_NUM_THREADS"], env["MKL_NUM_THREADS"]), ("6", "6"))

    def test_missing_nano_weights_fail_offline(self):
        with patch(
            "huggingface_hub.try_to_load_from_cache", side_effect=[__file__, None]
        ):
            with self.assertRaisesRegex(RuntimeError, "model.safetensors"):
                identity()


class InferenceTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.connections = []
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "asr.sock"

        def infer(x, *, boost, phrases):
            return f"{int(x[0])} {','.join(phrases)}"

        self.engine = Engine(infer, dict(revision="a"))
        self.server = asyncio.create_task(self.engine.serve(self.path, idle=0.2))
        for _ in range(100):
            if self.path.exists():
                break
            await asyncio.sleep(0.002)
        self.assertTrue(self.path.exists())

    async def asyncTearDown(self):
        for connection in self.connections:
            connection.close()
        self.server.cancel()
        await asyncio.gather(self.server, return_exceptions=True)

    async def client(self, rev="a"):
        sock = socket.socket(socket.AF_UNIX)
        self.connections.append(sock)
        sock.settimeout(2)
        sock.connect(str(self.path))
        conn = await asyncio.to_thread(Connection, sock, dict(revision=rev))
        return conn

    async def test_same_epoch_different_connections_and_idle_exit(self):
        a, b = await asyncio.gather(self.client(), self.client())
        self.assertNotEqual(a.id, b.id)
        meta = dict(epoch=1, utterance=1, kind="final")

        async def ask(c, n, terms):
            return await asyncio.to_thread(c, meta, np.full(512, n), terms)

        self.assertEqual(
            await asyncio.gather(ask(a, 1, {"가": 2}), ask(b, 2, {"나": 2})),
            ["1 가", "2 나"],
        )
        a.close()
        await asyncio.sleep(0.24)
        self.assertFalse(b.disconnected())
        self.assertEqual(await ask(b, 3, {}), "3 ")
        b.close()
        await asyncio.wait_for(self.server, 1)
        self.assertFalse(self.path.exists())

    async def test_profile_conflict(self):
        with self.assertRaisesRegex(RuntimeError, "Incompatible"):
            await self.client("b")

    async def test_bad_header_isolated(self):
        a, b = await self.client(), await self.client()
        a.sock.sendall(HEADER.pack(1, MAX_SAMPLES + 1))
        self.assertEqual(await asyncio.to_thread(a.sock.recv, 1), b"")
        self.assertTrue(a.disconnected())
        self.assertFalse(b.disconnected())
        with self.assertRaises(ValueError):
            packet({}, MAX_SAMPLES + 1)

    async def test_queue_limits_priority_and_fairness(self):
        seen = []

        def infer(x, **kwargs):
            seen.append(x)
            return x

        s = Scheduler(infer)

        def task(n, kind="final", mic=True):
            return asyncio.create_task(
                s.submit(asyncio.StreamReader(), dict(terms={}, kind=kind, mic=mic), n)
            )

        jobs = [task(0, "preview"), task(1, mic=False)] + [task(i) for i in range(2, 9)]
        await asyncio.sleep(0)
        self.assertEqual(await task(9), dict(error="overload"))
        self.assertEqual(await task(10, "preview"), dict(error="overload"))
        worker = asyncio.create_task(s.run())
        try:
            await asyncio.wait_for(asyncio.gather(*jobs), 2)
            self.assertEqual(seen, [2, 1, 3, 4, 5, 6, 7, 8, 0])
            self.assertEqual(s.finals, 0)
        finally:
            worker.cancel()
            await asyncio.gather(worker, return_exceptions=True)


class RuntimeTests(unittest.TestCase):
    def test_reject_public_directory(self):
        with (
            tempfile.TemporaryDirectory() as root,
            patch.dict(os.environ, XDG_RUNTIME_DIR=root),
        ):
            path = runtime()
            self.assertEqual(path.stat().st_mode & 0o777, 0o700)
            path.chmod(0o755)
            with self.assertRaises(PermissionError):
                runtime()

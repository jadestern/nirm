import importlib.util
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "speech", Path(__file__).resolve().parents[1] / "src/ask/synthesize.py"
)
speech = importlib.util.module_from_spec(spec)
spec.loader.exec_module(speech)


class Speech(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "job"

    def job(self, voice):
        self.path.write_text(
            json.dumps(
                {
                    "items": [
                        dict(
                            voice=voice,
                            text="확인",
                            wav=str(self.path.parent / "out.wav"),
                        )
                    ]
                }
            )
        )
        return self.path

    def test_invalid_voice_never_starts_a_process_or_request(self):
        with (
            patch.object(speech.http.client, "HTTPConnection") as connection,
            patch.object(speech.os, "execv") as fallback,
        ):
            for name in ["S02", "S07", "../other", "unknown"]:
                with self.assertRaises(ValueError):
                    speech.synthesize(self.job(name))
            connection.assert_not_called()
            fallback.assert_not_called()

    def test_offline(self):
        with (
            patch.object(speech.http.client, "HTTPConnection") as connection,
            patch.object(speech.os, "execv") as fallback,
            patch.dict(speech.os.environ, {}),
        ):
            connection.return_value.request.side_effect = ConnectionRefusedError()
            speech.synthesize(self.job("Yerin"))
            self.assertEqual(fallback.call_args.args[0].name, "phonon")
            self.assertEqual(fallback.call_args.args[1][1], "reading")

    def cloud_job(self):
        job = self.job("Yerin")
        item = json.loads(job.read_text())
        item["items"][0]["allow_cloud"] = True
        job.write_text(json.dumps(item))
        config = self.path.parent / "vertex.json"
        config.write_text('{"project":"testing"}')
        return job, config

    def test_cloud_fallback(self):
        job, config = self.cloud_job()
        for error in (
            TimeoutError(),
            ConnectionError(),
            ValueError(),
            speech.subprocess.CalledProcessError(1, "gcloud"),
            FileNotFoundError(),
        ):
            with (
                patch.object(speech, "CONFIG", config),
                patch.object(speech, "vertex", side_effect=error) as v,
                patch.object(speech, "synthesize") as local,
                patch.dict(speech.os.environ, {"NIRM_LOCAL_TTS": ""}),
            ):
                self.assertEqual(speech.render(job), "phonon")
                v.assert_called_once()
                local.assert_called_once()
                self.assertTrue(job.with_suffix(".failed").exists())

    def test_reuse_and_expiration(self):
        with (
            patch.object(speech, "access_token", side_effect=["a", "b"]) as auth,
            patch.object(speech.http.client, "HTTPSConnection") as conn,
            patch.object(speech.time, "monotonic", return_value=10) as clock,
            patch.object(speech, "collect"),
        ):
            session = speech.VertexSession()
            session.prepare()
            conn.return_value.getresponse.return_value.status = 200
            for text in ["안녕하세요", "다음 화면입니다"]:
                speech.vertex(text, {"project": "testing"}, session=session)
            auth.assert_called_once()
            conn.assert_called_once()
            self.assertEqual(conn.return_value.request.call_count, 2)
            clock.return_value = 191
            session.prepare()
            self.assertEqual(session.token, "b")
            session.reset()
            self.assertFalse(session.token)
            conn.return_value.close.assert_called_once()

    def test_stream_protocol(self):
        _, config = self.cloud_job()
        lines = ["warm", '"비밀번호"', '"내용"', '"재시도"']
        out = speech.io.StringIO()
        with (
            patch.object(speech, "CONFIG", config),
            patch.dict(speech.os.environ, {"NIRM_LOCAL_TTS": ""}),
            patch.object(speech.sys, "stdin", speech.io.StringIO(chr(10).join(lines))),
            patch.object(speech.sys, "stdout", out),
            patch.object(speech, "VertexSession") as session,
            patch.object(speech, "vertex", side_effect=[TimeoutError(), None]) as v,
            patch.object(speech.signal, "signal"),
        ):
            session.return_value.token = ""
            speech.serve()
            session.return_value.prepare.assert_called_once()
            session.return_value.reset.assert_called_once()
            self.assertEqual(v.call_count, 2)
            self.assertEqual(out.getvalue().splitlines(), ["local", "failed", "done"])

    def test_failed_warmup_never_retries_auth_on_the_voice_path(self):
        _, config = self.cloud_job()
        out = speech.io.StringIO()
        with (
            patch.object(speech, "CONFIG", config),
            patch.dict(speech.os.environ, {"NIRM_LOCAL_TTS": ""}),
            patch.object(
                speech.sys, "stdin", speech.io.StringIO('warm\nwarm\n"음성"\n')
            ),
            patch.object(speech.sys, "stdout", out),
            patch.object(speech, "access_token", side_effect=TimeoutError()) as auth,
            patch.object(speech.signal, "signal"),
        ):
            speech.serve()
            auth.assert_called_once()
            self.assertEqual(out.getvalue().splitlines(), ["failed"])

    def test_status(self):
        for status in [401, 403, 429, 500, 503]:
            with (
                patch.object(speech.http.client, "HTTPSConnection") as conn,
                patch.object(
                    speech.subprocess, "check_output", return_value="test-token"
                ),
            ):
                conn.return_value.getresponse.return_value.status = status
                with self.assertRaises(ValueError):
                    speech.vertex("내용", {"project": "testing"})

    def test_cloud_success(self):
        job, config = self.cloud_job()
        with (
            patch.object(speech, "CONFIG", config),
            patch.object(speech, "vertex", return_value=b"test"),
            patch.object(speech, "synthesize") as local,
            patch.dict(speech.os.environ, {"NIRM_LOCAL_TTS": ""}),
        ):
            self.assertEqual(speech.render(job), "vertex")
            local.assert_not_called()
            self.assertFalse(job.with_suffix(".failed").exists())

    def test_never_send(self):
        job, config = self.cloud_job()
        for s in [
            "전화 010-1234-5678",
            "메일 test@example.com",
            "인증번호 100200",
            "비밀번호",
            "https://example.com",
            "API key",
            "",
        ]:
            self.assertFalse(speech.safe(s))
        with (
            patch.object(speech, "CONFIG", config),
            patch.object(speech, "vertex") as v,
            patch.object(speech, "synthesize") as local,
            patch.dict(speech.os.environ, {"NIRM_LOCAL_TTS": "1"}),
        ):
            speech.render(job)
            v.assert_not_called()
            local.assert_called_once()

    def test_local_helper_reuses_process_and_rejects_incomplete_wav(self):
        import io

        audio = io.BytesIO()
        with speech.wave.open(audio, "wb") as wav:
            wav.setparams((1, 2, 24000, 0, "NONE", ""))
            wav.writeframes(bytes(12000))
        data = audio.getvalue()
        output = io.StringIO()
        with (
            patch.object(speech.sys, "stdin", io.StringIO('warm\n"첫째"\n"둘째"\n')),
            patch.object(speech.sys, "stdout", output),
            patch.object(speech, "phonon", side_effect=[data[:-2], data]) as local,
            patch.object(speech, "VertexSession") as cloud,
        ):
            speech.serve_local()
        cloud.assert_not_called()
        self.assertEqual(local.call_count, 2)
        failure, first, second, done = output.getvalue().splitlines()
        self.assertEqual((failure, done), ("failed", "done"))
        self.assertEqual(
            b"".join(speech.base64.b64decode(x[4:]) for x in (first, second)),
            bytes(12000),
        )

    def test_truncated_or_non_audio_response(self):
        def event(result):
            return b"data: " + json.dumps({"candidates": [result]}).encode()

        sound = {
            "content": {
                "parts": [
                    {
                        "inlineData": {
                            "data": speech.base64.b64encode(bytes(6000)).decode(),
                            "mimeType": "audio/l16; rate=24000; channels=1",
                        }
                    }
                ]
            }
        }
        blocks = []
        with self.assertRaises(ValueError):
            speech.collect([event(sound)], blocks.append)
        self.assertFalse(blocks)

        def packets():
            yield event(sound)
            yield event(sound)
            self.assertEqual(blocks, [bytes(12000)])
            yield event(sound)
            yield event({"finishReason": "STOP"})

        speech.collect(packets(), blocks.append)
        self.assertEqual(b"".join(blocks), bytes(18000))
        for events in [
            [],
            [event(sound)],
            [event(sound), event({"finishReason": "SAFETY"})],
            [b"data: broken"],
            [event({"finishReason": "STOP"})],
        ]:
            with self.assertRaises(ValueError):
                speech.collect(events)
        self.assertEqual(
            speech.collect([event(sound), event({"finishReason": "STOP"})])[:4], b"RIFF"
        )


if __name__ == "__main__":
    unittest.main()

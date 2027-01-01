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


if __name__ == "__main__":
    unittest.main()

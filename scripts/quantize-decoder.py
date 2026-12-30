"""Build a candidate INT8 decoder locally. Does not change the active profile."""

import os
from pathlib import Path
import tempfile

from onnxruntime.quantization import QuantType, quantize_dynamic


def main():
    root = Path(__file__).resolve().parents[1] / "models/nano-onnx"
    with tempfile.TemporaryDirectory(dir=root) as staging:
        path = Path(staging) / "decoder.int8.onnx"
        quantize_dynamic(
            str(root / "decoder.onnx"),
            str(path),
            op_types_to_quantize=["MatMul", "Gemm"],
            per_channel=True,
            weight_type=QuantType.QInt8,
        )
        os.replace(path, root / path.name)


if __name__ == "__main__":
    main()

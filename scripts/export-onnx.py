"""One-time, offline export of the pinned Nano checkpoint. No Python at runtime."""

from pathlib import Path
import shutil
import sys

import numpy as np
import torch
from torch import nn
from transformers import AutoModelForSpeechSeq2Seq, AutoProcessor
from transformers.models.cohere_asr_v2.modeling_cohere_asr_v2 import (
    apply_rotary_pos_emb,
    eager_attention_forward,
)

from stt.worker import MODEL_ID, MODEL_REVISION


def heads(x):
    return x.reshape(x.shape[0], x.shape[1], -1, 128)


def kv(attn, x):
    return (
        attn.k_norm(heads(attn.k_proj(x))).transpose(1, 2),
        heads(attn.v_proj(x)).transpose(1, 2),
    )


class Encoder(nn.Module):
    """One unpadded clip, with reusable cross-attention projections."""

    def __init__(self, model):
        super().__init__()
        self.encoder = model.encoder
        self.project = model.multi_modal_projector
        self.cross = nn.ModuleList(
            [layer.encoder_attn for layer in model.decoder.layers]
        )

    def forward(self, features):
        x = self.encoder.subsampler(features)
        rotary = self.encoder.rotary_emb(x, torch.arange(x.shape[1])[None])
        for layer in self.encoder.layers:
            x = layer(
                x, attention_mask=None, conv_mask=None, position_embeddings=rotary
            )
        x = self.project(self.encoder.out_norm(x))
        return torch.stack([tensor for attn in self.cross for tensor in kv(attn, x)])


def attention(attn, q, k, v, mask=None):
    x, _ = eager_attention_forward(attn, q, k, v, mask, attn.scaling)
    return attn.o_proj(x.flatten(2))


class Decoder(nn.Module):
    """Prompt or next step. Share audio between beams and reorder only self KV."""

    def __init__(self, model):
        super().__init__()
        self.dec = model.model.decoder
        self.out = model.proj_out

    def forward(self, tokens, audio, past, parents):
        x = self.dec.embed_tokens(tokens)
        offset = past.shape[3]
        pos = torch.arange(tokens.shape[1]) + offset
        cos, sin = self.dec.rotary_emb(x, pos[None])
        future = torch.arange(offset + tokens.shape[1])[None, :] > pos[:, None]
        mask = future.float() * -1e30
        past = past.index_select(0, parents)
        present = []
        for i, layer in enumerate(self.dec.layers):
            attn = layer.self_attn
            h = layer.input_layernorm(x)
            q = attn.q_norm(heads(attn.q_proj(h))).transpose(1, 2)
            k, v = kv(attn, h)
            q, k = apply_rotary_pos_emb(q, k, cos, sin)
            k = torch.cat([past[:, 2 * i], k], dim=2)
            v = torch.cat([past[:, 2 * i + 1], v], dim=2)
            present.extend([k, v])
            x = x + attention(attn, q, k, v, mask)
            attn = layer.encoder_attn
            h = layer.post_attention_layernorm(x)
            q = attn.q_norm(heads(attn.q_proj(h))).transpose(1, 2)
            x = x + attention(attn, q, audio[2 * i], audio[2 * i + 1])
            x = x + layer.mlp(layer.final_layernorm(x))
        return self.out(self.dec.norm(x[:, -1])), torch.stack(present, dim=1)


@torch.no_grad()
def main(dest):
    dest.mkdir(parents=True, exist_ok=False)
    opts = dict(local_files_only=True, revision=MODEL_REVISION)
    proc = AutoProcessor.from_pretrained(MODEL_ID, **opts)
    model = AutoModelForSpeechSeq2Seq.from_pretrained(
        MODEL_ID, **opts, dtype=torch.float32, attn_implementation="eager"
    ).eval()
    features = proc.apply_transcription_request(
        np.zeros(32000, np.float32), language="ko"
    )
    tokens = features["decoder_input_ids"]
    assert tokens.tolist() == [[13764, 7, 4, 5, 221, 110]]
    enc = Encoder(model.model).eval()
    dec = Decoder(model).eval()
    feat = features["input_features"][:, :-1].contiguous()
    audio = enc(feat)
    # Trace the decoder with a populated cache. The first call uses past length zero.
    args = (tokens, audio, torch.zeros(1, 8, 4, 2, 128), torch.tensor([0]))
    torch.onnx.export(
        dec,
        args,
        dest / "decoder.onnx",
        dynamo=False,
        opset_version=18,
        input_names=["tokens", "audio", "past", "parents"],
        output_names=["logits", "present"],
        dynamic_axes={
            "tokens": {0: "batch", 1: "steps"},
            "audio": {3: "time"},
            "past": {0: "previous", 3: "cached"},
            "parents": {0: "batch"},
            "logits": {0: "batch"},
            "present": {0: "batch", 3: "total"},
        },
    )
    torch.onnx.export(
        enc,
        (feat,),
        dest / "encoder.onnx",
        dynamo=False,
        opset_version=18,
        input_names=["features"],
        output_names=["audio"],
        dynamic_axes={"features": {1: "frames"}, "audio": {3: "time"}},
    )
    proc.feature_extractor.mel_filters.numpy().astype("<f4").tofile(dest / "mel.f32")
    torch.hann_window(400, periodic=False).numpy().astype("<f4").tofile(
        dest / "hann.f32"
    )
    proc.tokenizer.backend_tokenizer.save(str(dest / "tokenizer.json"))
    packages = Path(sys.prefix) / "lib/python3.12/site-packages"
    shutil.copyfile(
        next((packages / "onnxruntime/capi").glob("libonnxruntime.so.*")),
        dest / "libonnxruntime.so",
    )
    shutil.copyfile(
        packages / "silero_vad/data/silero_vad_16k_op15.onnx", dest / "silero.onnx"
    )
    shutil.copyfile(packages / "onnxruntime/LICENSE", dest / "onnxruntime-LICENSE")
    (dest / "revision").write_text(MODEL_REVISION + "\n")


if __name__ == "__main__":
    main(Path(sys.argv[1]))

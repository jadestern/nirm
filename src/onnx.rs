//! Cohere Transcribe 2 Nano. All decoding state is request-local.
mod features;
mod search;
use anyhow::{Result, anyhow, ensure};
use ort::{
    ep,
    memory::{AllocationDevice, AllocatorType, MemoryInfo, MemoryType},
    session::Session,
    value::Tensor,
};
use search::{Bias, Search};
use serde_json::Value;
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tokenizers::Tokenizer;

pub const MODEL: &str = "models/nano-onnx";
pub const REVISION: &str = "d99838e261282b5198596c33d7a106ca66230ff0";
const PROMPT: [u32; 6] = [13764, 7, 4, 5, 221, 110];
const EOS: u32 = 3;
const LIMIT: usize = 256;

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CpuConfig {
    pub threads: usize,
    #[serde(default)]
    pub int8_decoder: bool,
}

impl CpuConfig {
    pub fn load(dir: &Path) -> Result<Self> {
        match std::fs::read(dir.join("cpu.json")) {
            Ok(data) => {
                let config: Self = serde_json::from_slice(&data)?;
                ensure!(
                    (1..=64).contains(&config.threads),
                    "CPU threads must be in 1..=64"
                );
                if config.int8_decoder {
                    ensure!(
                        dir.join("decoder.int8.onnx").is_file(),
                        "INT8 decoder missing"
                    );
                }
                Ok(config)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                threads: 6,
                int8_decoder: false,
            }),
            Err(e) => Err(e.into()),
        }
    }
}

pub struct Nano {
    cuda: bool,
    features: features::Features,
    tokenizer: Tokenizer,
    encoder: Session,
    decoder: Session,
}
impl Nano {
    pub fn load(cpu: Option<CpuConfig>) -> Result<Self> {
        let cuda = cpu.is_none();
        let dir = Path::new(MODEL);
        ensure!(
            std::fs::read_to_string(dir.join("revision"))?.trim() == REVISION,
            "Nano version"
        );
        let env = ort::init_from(
            dir.join(if cuda {
                "cuda/libonnxruntime.so"
            } else {
                "libonnxruntime.so"
            })
            .canonicalize()?,
        )?
        .build()?;
        let session = |name: &str| -> Result<Session> {
            let builder = Session::builder(&env)?
                .with_intra_threads(cpu.map_or(1, |c| c.threads))
                .map_err(|e| anyhow!("{e}"))?
                .with_inter_threads(1)
                .map_err(|e| anyhow!("{e}"))?
                .with_config_entry("session.force_spinning_stop", "1")
                .map_err(|e| anyhow!("{e}"))?;
            let mut builder = if cuda {
                let provider = ep::CUDA::default()
                    .with_tf32(false)
                    .with_conv_max_workspace(false)
                    .with_conv_algorithm_search(ep::cuda::ConvAlgorithmSearch::Heuristic)
                    .with_arena_extend_strategy(ep::ArenaExtendStrategy::SameAsRequested)
                    .build()
                    .error_on_failure();
                builder
                    .with_memory_pattern(false)
                    .map_err(|e| anyhow!("{e}"))?
                    .with_execution_providers([provider])
                    .map_err(|e| anyhow!("{e}"))?
            } else {
                builder
            };
            Ok(builder.commit_from_file(dir.join(name))?)
        };
        let tokenizer =
            Tokenizer::from_file(dir.join("tokenizer.json")).map_err(|e| anyhow!("{e}"))?;
        Ok(Self {
            cuda,
            features: features::Features::load(dir)?,
            tokenizer,
            encoder: session("encoder.onnx")?,
            decoder: session(if cpu.is_some_and(|c| c.int8_decoder) {
                "decoder.int8.onnx"
            } else {
                "decoder.onnx"
            })?,
        })
    }

    fn generate(&mut self, pcm: &[f32], bias: &Bias) -> Result<Option<String>> {
        let feat = self.features.extract(pcm)?;
        let features = Tensor::from_array(([1, feat.len() / 128, 128], feat))?;
        // Keep cross attention and the growing decoder KV cache on device.
        let binding = if self.cuda {
            let gpu = MemoryInfo::new(
                AllocationDevice::CUDA,
                0,
                AllocatorType::Device,
                MemoryType::Default,
            )?;
            let cpu = MemoryInfo::new(
                AllocationDevice::CPU,
                0,
                AllocatorType::Device,
                MemoryType::CPUOutput,
            )?;
            let mut enc = self.encoder.create_binding()?;
            enc.bind_input("features", &features)?;
            enc.bind_output_to_device("audio", &gpu)?;
            Some((enc, gpu, cpu))
        } else {
            None
        };
        let encoded = if let Some((enc, _, _)) = &binding {
            self.encoder.run_binding(enc)?
        } else {
            self.encoder.run(ort::inputs![features])?
        };
        let audio = &encoded["audio"];
        let mut past = Tensor::from_array(([1, 8, 4, 0, 128], Vec::<f32>::new()))?.into_dyn();
        let mut search = Search::new();
        for _ in 0..LIMIT {
            let (batch, tokens, parents) = search.inputs();
            let ids = Tensor::from_array(([batch, tokens.len() / batch], tokens))?;
            let parents = Tensor::from_array(([batch], parents))?;
            let mut step;
            let mut result = if let Some((_, gpu, cpu)) = &binding {
                step = self.decoder.create_binding()?;
                step.bind_input("tokens", &ids)?;
                step.bind_input("audio", audio)?;
                step.bind_input("past", &past)?;
                step.bind_input("parents", &parents)?;
                step.bind_output_to_device("logits", cpu)?;
                step.bind_output_to_device("present", gpu)?;
                self.decoder.run_binding(&step)?
            } else {
                self.decoder.run(ort::inputs![ids, audio, &past, parents])?
            };
            let (_, logits) = result["logits"].try_extract_tensor::<f32>()?;
            ensure!(logits.len() == 16384 * batch, "invalid logits");
            if let Some(ids) = search.advance(logits, bias) {
                if !complete(&ids) {
                    return Ok(None);
                }
                let text = self
                    .tokenizer
                    .decode(&ids, true)
                    .map_err(|e| anyhow!("{e}"))?;
                return Ok(Some(text.trim().to_owned()));
            }
            past = result
                .remove("present")
                .ok_or_else(|| anyhow!("missing KV"))?;
        }
        Ok(None)
    }
    pub fn infer(&mut self, pcm: &[f32], terms: &Value) -> Result<Option<String>> {
        let bias = Bias::new(&self.tokenizer, terms)?;
        let deadline = Instant::now() + Duration::from_secs(4);
        let first = self.generate(pcm, &bias)?;
        if first.is_some() {
            return Ok(first);
        }
        let Some(split) = boundary(pcm) else {
            return Ok(None);
        };
        let mut parts = vec![];
        for clip in [&pcm[..split], &pcm[split..]] {
            if Instant::now() >= deadline {
                return Ok(None);
            }
            let Some(t) = self.generate(clip, &bias)? else {
                return Ok(None);
            };
            if t.is_empty() {
                return Ok(None);
            }
            parts.push(t);
        }
        Ok(Some(parts.join(" ")))
    }
}
fn complete(ids: &[u32]) -> bool {
    ids.last() == Some(&EOS)
        && ids.len() < LIMIT
        && !(8..=ids.len() / 4).any(|n| ids.windows(n * 4).any(|w| w[n..] == w[..3 * n]))
}
fn boundary(pcm: &[f32]) -> Option<usize> {
    if pcm.len() < 48000 {
        return None;
    }
    let energy: Vec<_> = pcm
        .as_chunks::<320>()
        .0
        .iter()
        .map(|c| (c.iter().map(|x| x * x).sum::<f32>() / 320.).sqrt())
        .collect();
    let peak = |a: &[f32]| a.iter().copied().fold(0., f32::max);
    let n = energy.len();
    (n / 3..2 * n / 3)
        .filter(|&i| {
            let floor = peak(&energy[..i - 4]).min(peak(&energy[i + 4..]));
            floor >= 0.01 && peak(&energy[i - 4..i + 4]) < (floor / 30.).min(0.003)
        })
        .min_by_key(|i| i.abs_diff(n / 2))
        .map(|i| i * 320)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpu_profile_is_explicit_and_validated() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join("cpu.json");
        let default = CpuConfig::load(root).unwrap();
        assert_eq!(default.threads, 6);
        assert!(!default.int8_decoder);
        for invalid in [
            r#"{"threads":0}"#,
            r#"{"threads":65}"#,
            r#"{"threads":8,"unknown":true}"#,
            r#"{"threads":8,"int8_decoder":true}"#,
        ] {
            std::fs::write(&file, invalid).unwrap();
            assert!(CpuConfig::load(root).is_err());
        }
        std::fs::write(&file, r#"{"threads":8}"#).unwrap();
        assert_eq!(CpuConfig::load(root).unwrap().threads, 8);
        std::fs::write(root.join("decoder.int8.onnx"), []).unwrap();
        std::fs::write(&file, r#"{"threads":6,"int8_decoder":true}"#).unwrap();
        assert!(CpuConfig::load(root).unwrap().int8_decoder);
    }

    #[test]
    fn incomplete_transcripts_never_escape() {
        assert!(!complete(&[]));
        assert!(!complete(&[4, 19]));
        assert!(complete(&[4, 19, 3]));
        let mut full = vec![4; LIMIT];
        full[LIMIT - 1] = EOS;
        assert!(!complete(&full));
        let mut repeated = [8, 9, 10, 11, 12, 13, 14, 15].repeat(4);
        repeated.push(EOS);
        assert!(!complete(&repeated));
    }
    #[test]
    fn split_only_with_real_pause() {
        assert_eq!(boundary(&vec![0.; 64000]), None);
        let mut clip = vec![0.12; 64000];
        assert_eq!(boundary(&clip), None);
        clip[30000..34000].fill(0.);
        assert_eq!(boundary(&clip), Some(32000));
    }
}

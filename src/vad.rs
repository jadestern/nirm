//! Silero VAD, one 32 ms frame at a time. Keep the recurrent state private to a session.
use anyhow::{Result, anyhow};
use ort::{session::Session, value::Tensor};

pub struct Vad {
    session: Session,
    state: Vec<f32>,
    context: [f32; 64],
}
impl Vad {
    pub fn load() -> Result<Self> {
        let (lib, model) = if crate::engine::Backend::selected()? != crate::engine::Backend::Torch {
            let dir = std::path::Path::new(crate::onnx::MODEL);
            (dir.join("libonnxruntime.so"), dir.join("silero.onnx"))
        } else {
            let packages = std::path::Path::new(".venv/lib/python3.12/site-packages");
            let lib = std::fs::read_dir(packages.join("onnxruntime/capi"))?
                .flatten()
                .map(|f| f.path())
                .find(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("libonnxruntime.so.")
                })
                .ok_or_else(|| anyhow!("ONNX runtime missing"))?;
            (
                lib,
                packages.join("silero_vad/data/silero_vad_16k_op15.onnx"),
            )
        };
        let env = ort::init_from(lib.canonicalize()?)?.build()?;
        let session = Session::builder(&env)?
            .with_intra_threads(1)
            .map_err(|e| anyhow!("{e}"))?
            .with_inter_threads(1)
            .map_err(|e| anyhow!("{e}"))?
            .commit_from_file(model)?;
        Ok(Self {
            session,
            state: vec![0.; 256],
            context: [0.; 64],
        })
    }
    pub fn reset(&mut self) {
        self.state.fill(0.);
        self.context.fill(0.);
    }
    pub fn probability(&mut self, frame: &[f32]) -> Result<f32> {
        let data = Tensor::from_array(([1, 576], [&self.context[..], frame].concat()))?;
        self.context.copy_from_slice(&frame[448..]);
        let state = Tensor::from_array(([2, 1, 128], self.state.clone()))?;
        let rate = Tensor::from_array(([0usize; 0], vec![16000i64]))?;
        let outputs = self
            .session
            .run(ort::inputs!["input"=>data,"state"=>state,"sr"=>rate])?;
        self.state
            .copy_from_slice(outputs[1].try_extract_tensor::<f32>()?.1);
        Ok(outputs[0].try_extract_tensor::<f32>()?.1[0])
    }
}

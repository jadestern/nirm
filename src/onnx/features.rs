//! Single-channel 16 kHz Nano preprocessing. Match the checkpoint's seeded
//! dither, constant-padded STFT, Slaney filters and sample standard deviation.
use anyhow::{Result, ensure};
use realfft::{RealFftPlanner, RealToComplex};
use std::{path::Path, sync::Arc};

pub struct Features {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    filters: Vec<Vec<(usize, f32)>>,
}
fn floats(file: &Path, count: usize) -> Result<Vec<f32>> {
    let data = std::fs::read(file)?;
    ensure!(data.len() == count * 4, "incorrect feature asset size");
    Ok(data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}

fn dither(n: usize) -> Vec<f32> {
    let mut random = rand_mt::Mt::new(n as u32);
    let mut uniform = || (random.next_u32() & 0xff_ffff) as f32 / 16777216.;
    let mut noise: Vec<_> = (0..n).map(|_| uniform()).collect();
    let transform = |block: &mut [f32]| {
        for i in 0..8 {
            let radius = (-2. * (1. - block[i]).ln()).sqrt() * 1e-5;
            let (s, c) = (std::f32::consts::TAU * block[i + 8]).sin_cos();
            block[i] = radius * c;
            block[i + 8] = radius * s;
        }
    };
    for block in noise.as_chunks_mut::<16>().0 {
        transform(block)
    }
    if !n.is_multiple_of(16) {
        let tail = &mut noise[n - 16..];
        tail.fill_with(uniform);
        transform(tail);
    }
    noise
}
impl Features {
    pub fn load(dir: &Path) -> Result<Self> {
        let filters = floats(&dir.join("mel.f32"), 257 * 128)?
            .as_chunks::<257>()
            .0
            .iter()
            .map(|row| {
                row.iter()
                    .copied()
                    .enumerate()
                    .filter(|(_, w)| *w != 0.)
                    .collect()
            })
            .collect();
        Ok(Self {
            fft: RealFftPlanner::new().plan_fft_forward(512),
            window: floats(&dir.join("hann.f32"), 400)?,
            filters,
        })
    }
    pub fn extract(&self, pcm: &[f32]) -> Result<Vec<f32>> {
        ensure!((320..=384000).contains(&pcm.len()), "audio length");
        let frames = pcm.len() / 160;
        let mut signal = vec![0f32; pcm.len() + 400];
        let mut last = 0.;
        for (i, v) in dither(pcm.len()).into_iter().enumerate() {
            let x = pcm[i] + v;
            signal[i + 200] = x - 0.97 * last;
            last = x;
        }
        let mut buffer = [0.; 512];
        let mut freq = self.fft.make_output_vec();
        let mut scratch = self.fft.make_scratch_vec();
        let mut out = vec![0.; frames * 128];
        let mut sum = [0f64; 128];
        let mut square = [0f64; 128];
        for (t, row) in out.as_chunks_mut::<128>().0.iter_mut().enumerate() {
            buffer.fill(0.);
            for (j, w) in self.window.iter().enumerate() {
                buffer[j + 56] = w * signal[t * 160 + j]
            }
            self.fft
                .process_with_scratch(&mut buffer, &mut freq, &mut scratch)?;
            let power: [f32; 257] = std::array::from_fn(|i| freq[i].norm_sqr());
            for (k, filter) in self.filters.iter().enumerate() {
                let energy = filter.iter().map(|&(i, w)| w * power[i]).sum::<f32>();
                row[k] = (energy + 1. / 16777216.).ln();
                sum[k] += row[k] as f64;
                square[k] += (row[k] as f64).powi(2);
            }
        }
        for k in 0..128 {
            let mean = sum[k] / frames as f64;
            let sigma = ((square[k] - mean * sum[k]).max(0.) / (frames - 1) as f64).sqrt();
            for row in out.as_chunks_mut::<128>().0 {
                row[k] = (row[k] - mean as f32) / (sigma as f32 + 1e-5)
            }
        }
        Ok(out)
    }
}

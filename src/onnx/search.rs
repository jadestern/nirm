//! Greedy decoding with no terms; five beams and per-prefix bias otherwise.
use super::{EOS, PROMPT};
use anyhow::{Result, anyhow, ensure};
use serde_json::Value;
use std::collections::BTreeMap;
use tokenizers::Tokenizer;

const WIDTH: usize = 5;
pub(super) struct Bias(BTreeMap<Vec<u32>, f32>);
impl Bias {
    pub fn new(tok: &Tokenizer, terms: &Value) -> Result<Self> {
        let mut bias = BTreeMap::new();
        for (term, value) in terms.as_object().ok_or_else(|| anyhow!("terms"))? {
            let w = value.as_f64().ok_or_else(|| anyhow!("weight"))? as f32;
            ensure!(w.is_finite() && term.chars().count() <= 256, "invalid term");
            for form in [term.clone(), format!(" {term}")] {
                let encoded = tok.encode(form, false).map_err(|e| anyhow!("{e}"))?;
                let ids = encoded.get_ids();
                if ids.len() == 1 {
                    bias.insert(ids.to_vec(), w.min(1.));
                }
                for end in 2..=ids.len() {
                    bias.insert(ids[..end].to_vec(), w);
                }
            }
        }
        Ok(Self(bias))
    }
    fn apply(&self, history: &[u32], scores: &mut [f32]) {
        for (seq, weight) in &self.0 {
            if let Some((&token, prefix)) = seq.split_last()
                && history.ends_with(prefix)
            {
                scores[token as usize] += weight;
            }
        }
    }
}
struct Beam {
    ids: Vec<u32>,
    parent: i64,
    score: f32,
}
pub(super) struct Search {
    live: Vec<Beam>,
    finished: Vec<Beam>,
}
impl Search {
    pub fn new() -> Self {
        Self {
            live: vec![Beam {
                ids: PROMPT.to_vec(),
                parent: 0,
                score: 0.,
            }],
            finished: vec![],
        }
    }
    pub fn inputs(&self) -> (usize, Vec<i64>, Vec<i64>) {
        let ids = if self.live[0].ids.len() == PROMPT.len() {
            PROMPT.map(i64::from).to_vec()
        } else {
            self.live
                .iter()
                .map(|b| *b.ids.last().unwrap() as i64)
                .collect()
        };
        (
            self.live.len(),
            ids,
            self.live.iter().map(|b| b.parent).collect(),
        )
    }
    pub fn advance(&mut self, logits: &[f32], bias: &Bias) -> Option<Vec<u32>> {
        if bias.0.is_empty() {
            let ids = &mut self.live[0].ids;
            let token = logits
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))?
                .0 as u32;
            ids.push(token);
            return (token == EOS).then(|| ids[PROMPT.len()..].to_vec());
        }
        let vocab = logits.len() / self.live.len();
        let mut candidates: Vec<(f32, usize, u32)> = Vec::with_capacity(2 * WIDTH + 1);
        for (row, (beam, values)) in self.live.iter().zip(logits.chunks_exact(vocab)).enumerate() {
            let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let logsum = values.iter().map(|x| (x - max).exp()).sum::<f32>().ln();
            let mut scores: Vec<_> = values.iter().map(|x| (x - max) - logsum).collect();
            bias.apply(&beam.ids, &mut scores);
            for (id, delta) in scores.into_iter().enumerate() {
                let score = beam.score + delta;
                if candidates.len() == 2 * WIDTH && score <= candidates[2 * WIDTH - 1].0 {
                    continue;
                }
                let at = candidates.partition_point(|&(s, _, _)| s > score);
                candidates.insert(at, (score, row, id as u32));
                candidates.truncate(2 * WIDTH);
            }
        }
        let step = (self.live[0].ids.len() + 1 - PROMPT.len()) as f32;
        let mut next = vec![];
        for (rank, (score, parent, id)) in candidates.into_iter().enumerate() {
            let mut ids = self.live[parent].ids.clone();
            ids.push(id);
            let mut beam = Beam {
                ids,
                parent: parent as i64,
                score,
            };
            if id == EOS {
                if rank < WIDTH {
                    beam.score /= step;
                    self.finished.push(beam);
                }
            } else if next.len() < WIDTH {
                next.push(beam);
            }
        }
        self.live = next;
        self.finished.sort_by(|a, b| b.score.total_cmp(&a.score));
        self.finished.truncate(WIDTH);
        (self.finished.len() == WIDTH
            && self.live[0].score / step <= self.finished[WIDTH - 1].score)
            .then(|| self.finished[0].ids[PROMPT.len()..].to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prefix_weight_is_local_and_additive() {
        let terms = Bias(BTreeMap::from([(vec![3], 1.), (vec![1, 2, 3], 4.)]));
        let mut scores = [0.; 4];
        terms.apply(&[8, 1, 2], &mut scores);
        assert_eq!(scores, [0., 0., 0., 5.]);
        let mut other = [0.; 4];
        terms.apply(&[1, 1], &mut other);
        assert_eq!(other[3], 1.);
        let mut plain = [0.; 4];
        Bias(BTreeMap::new()).apply(&[1, 2], &mut plain);
        assert_eq!(plain[3], 0.);
    }
    #[test]
    fn beam_branching_and_greedy_eos() {
        let mut search = Search::new();
        let bias = Bias(BTreeMap::from([(vec![PROMPT[5], 4], 4.)]));
        assert!(
            search
                .advance(&[0., 0., 0., -5., 1., 2., 3., 0., 0., 0.], &bias)
                .is_none()
        );
        let (batch, ids, parents) = search.inputs();
        assert_eq!(batch, 5);
        assert_eq!(ids[0], 4);
        assert_eq!(parents, vec![0; 5]);
        assert_eq!(
            Search::new().advance(&[1., 0., 2., 5.], &Bias(BTreeMap::new())),
            Some(vec![EOS])
        );
    }
}

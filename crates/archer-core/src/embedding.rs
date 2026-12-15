//! Optional offline BGE encoder. The embedding directory is supplied by the
//! native app and never taken from an LLM argument or a working folder.
//! Call embed on a blocking worker, outside the database lock.
#[cfg(target_os = "macos")]
pub use mac::{configure, embed};

#[cfg(not(target_os = "macos"))]
pub fn configure(_: std::path::PathBuf) {}

#[cfg(not(target_os = "macos"))]
pub fn embed(_: &str, _: bool) -> Option<Vec<f32>> {
    None
}

#[cfg(target_os = "macos")]
mod mac {
    use ort::{session::Session, value::Tensor};
    use std::{
        path::{Path, PathBuf},
        sync::{LazyLock, Mutex},
        time::{Duration, Instant},
    };
    use tokenizers::{Tokenizer, TruncationParams};

    const IDLE: Duration = Duration::from_secs(300);
    const QUERY_PREFIX: &str = "Represent this sentence for searching relevant passages: ";

    struct Encoder {
        tokenizer: Tokenizer,
        session: Session,
        last_use: Instant,
    }

    impl Encoder {
        fn load(dir: &Path) -> Option<Self> {
            let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json")).ok()?;
            tokenizer
                .with_truncation(Some(TruncationParams {
                    max_length: 512,
                    ..Default::default()
                }))
                .ok()?;
            let session = Session::builder()
                .ok()?
                .with_intra_threads(2)
                .ok()?
                .commit_from_file(dir.join("model_quantized.onnx"))
                .ok()?;
            Some(Self {
                tokenizer,
                session,
                last_use: Instant::now(),
            })
        }

        fn encode(&mut self, text: &str, query: bool) -> Option<Vec<f32>> {
            self.last_use = Instant::now();
            let mut input = String::from(if query { QUERY_PREFIX } else { "" });
            // Avoid tokenizing entire pasted documents just to truncate them.
            input.extend(text.chars().take(4096));
            let encoded = self.tokenizer.encode(input, true).ok()?;
            let tensor = |ids: &[u32]| {
                let data: Vec<_> = ids.iter().map(|&n| i64::from(n)).collect();
                Tensor::from_array(([1usize, ids.len()], data)).ok()
            };
            let outputs = self
                .session
                .run(ort::inputs![
                    "input_ids" => tensor(encoded.get_ids())?,
                    "attention_mask" => tensor(encoded.get_attention_mask())?,
                    "token_type_ids" => tensor(encoded.get_type_ids())?,
                ])
                .ok()?;
            let (shape, data) = outputs
                .get("last_hidden_state")?
                .try_extract_tensor::<f32>()
                .ok()?;
            if shape.last() != Some(&384) {
                return None;
            }
            // BGE uses the first token ([CLS]), then L2 normalization.
            let cls = data.get(..384)?;
            let norm = cls.iter().map(|x| x * x).sum::<f32>().sqrt();
            (norm.is_finite() && norm > 0.0).then(|| cls.iter().map(|x| x / norm).collect())
        }
    }

    #[derive(Default)]
    struct Cache {
        dir: Option<PathBuf>,
        encoder: Option<Encoder>,
        reaper: bool,
    }

    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

    pub fn configure(dir: PathBuf) {
        if let Ok(mut cache) = CACHE.lock() {
            cache.dir = Some(dir);
            cache.encoder = None;
        }
    }

    fn unload_when_idle() {
        let mut wait = IDLE;
        loop {
            std::thread::sleep(wait);
            let Ok(mut cache) = CACHE.lock() else { return };
            match cache
                .encoder
                .as_ref()
                .and_then(|e| IDLE.checked_sub(e.last_use.elapsed()))
            {
                Some(remaining) => wait = remaining,
                None => {
                    cache.encoder = None;
                    cache.reaper = false;
                    return;
                }
            }
        }
    }

    pub fn embed(text: &str, query: bool) -> Option<Vec<f32>> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let mut cache = CACHE.lock().ok()?;
        if cache.encoder.is_none() {
            let dir = cache.dir.as_ref()?;
            // A missing or incompatible resource disables semantic retrieval
            // until reconfigured. Never retry a bad load on every turn.
            cache.encoder = Encoder::load(dir);
            if cache.encoder.is_none() {
                cache.dir = None;
                return None;
            }
        }
        if !cache.reaper {
            cache.reaper = std::thread::Builder::new()
                .name("embedding-idle".into())
                .spawn(unload_when_idle)
                .is_ok();
        }
        cache.encoder.as_mut()?.encode(text, query)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn missing_resources_fall_back() {
            assert!(Encoder::load(Path::new("/nonexistent/archer/model")).is_none());
        }

        #[test]
        #[ignore = "requires scripts/fetch-embeddings.sh"]
        fn bge_semantic_retrieval() {
            configure(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../apps/desktop/src-tauri/embeddings"),
            );
            let q = embed("What is my favorite beverage?", true).expect("BGE query");
            let relevant = embed("I like drinking coffee in the morning.", false).unwrap();
            let other = embed("Our application uses SQLite for persistence.", false).unwrap();
            let similarity = |v: &[f32]| q.iter().zip(v).map(|(a, b)| a * b).sum::<f32>();
            assert_eq!(q.len(), 384);
            assert!((similarity(&q) - 1.).abs() < 0.0001);
            assert!(similarity(&relevant) > similarity(&other));
            assert_eq!(embed(&"long ".repeat(5000), true).unwrap().len(), 384);
            assert!(embed(" ", true).is_none());
            eprintln!(
                "BGE cosine scores: relevant {:.3}, unrelated {:.3}",
                similarity(&relevant),
                similarity(&other)
            );
        }
    }
}

//! Local CPU inference through the versioned sherpa-onnx C API.
#[allow(non_snake_case, dead_code, clippy::all)]
mod ffi;

use crate::{
    error::BackendError,
    stream::{AsrStream, HotwordDelta, Hypothesis, StreamConfig},
    traits::{AsrBackend, AsrCaps, BackendHealth, PrepareOpts, StreamCap},
    types::{AsrRequest, AsrResult, BackendId, BackendKind, BackendState, Timings},
};
use smartvoice_asr::{
    sherpa::{runtime_library, NEMOTRON, SENSEVOICE, VERSION},
    AsrError, ModelSearch,
};
use std::{
    ffi::{CStr, CString},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

fn failure(msg: impl ToString) -> BackendError {
    AsrError::Inference(msg.to_string()).into()
}
fn cpath(dir: &Path, name: &str) -> Result<CString, BackendError> {
    let path = dir.join(name);
    CString::new(path.to_str().ok_or_else(|| failure("模型路径不是 UTF-8"))?).map_err(failure)
}
enum Recognizer {
    Sense(*const ffi::SherpaOnnxOfflineRecognizer),
    Nemo(*const ffi::SherpaOnnxOnlineRecognizer),
}
struct Loaded {
    api: ffi::Api,
    rec: Recognizer,
}
// All calls on a recognizer are serialized by its owner's mutex. A stream has a single feeder.
unsafe impl Send for Loaded {}
impl Drop for Loaded {
    fn drop(&mut self) {
        unsafe {
            match self.rec {
                Recognizer::Sense(r) => self.api.SherpaOnnxDestroyOfflineRecognizer(r),
                Recognizer::Nemo(r) => self.api.SherpaOnnxDestroyOnlineRecognizer(r),
            }
        }
    }
}
impl Loaded {
    fn decode_sense(&self, pcm: &[f32]) -> Result<Recognition, BackendError> {
        let Recognizer::Sense(rec) = self.rec else {
            return Err(failure("当前模型不支持整段解码"));
        };
        let n = i32::try_from(pcm.len()).map_err(failure)?;
        unsafe {
            let stream = self.api.SherpaOnnxCreateOfflineStream(rec);
            if stream.is_null() {
                return Err(failure("SenseVoice 无法创建识别流"));
            }
            self.api
                .SherpaOnnxAcceptWaveformOffline(stream, 16000, pcm.as_ptr(), n);
            self.api.SherpaOnnxDecodeOfflineStream(rec, stream);
            let out = read_text(
                self.api.SherpaOnnxGetOfflineStreamResultAsJson(stream),
                self.api.SherpaOnnxDestroyOfflineStreamResultJson,
            );
            self.api.SherpaOnnxDestroyOfflineStream(stream);
            out
        }
    }
    fn open(model: &str, dir: &Path, language: &str) -> Result<Self, BackendError> {
        let lib = runtime_library()?;
        let api = unsafe { ffi::Api::new(&lib) }.map_err(|e| {
            failure(format!(
                "加载 {} 失败：{e}，请重新下载模型运行包",
                lib.display()
            ))
        })?;
        let reported = unsafe { CStr::from_ptr(api.SherpaOnnxGetVersionStr()) }.to_string_lossy();
        if reported.trim_start_matches('v') != VERSION {
            return Err(failure(format!("sherpa-onnx 版本不符：{reported}")));
        }
        let tokens = cpath(dir, "tokens.txt")?;
        let feat = ffi::SherpaOnnxFeatureConfig {
            sample_rate: 16000,
            feature_dim: 80,
        };
        let rec = match model {
            SENSEVOICE => {
                let model_file = cpath(dir, "model.int8.onnx")?;
                let language = CString::new(language).map_err(failure)?;
                let mut cfg = ffi::SherpaOnnxOfflineRecognizerConfig {
                    feat_config: feat,
                    ..Default::default()
                };
                cfg.model_config.tokens = tokens.as_ptr();
                cfg.model_config.num_threads = 4;
                cfg.model_config.sense_voice.model = model_file.as_ptr();
                cfg.model_config.sense_voice.language = language.as_ptr();
                cfg.model_config.sense_voice.use_itn = 1;
                let ptr = unsafe { api.SherpaOnnxCreateOfflineRecognizer(&cfg) };
                if ptr.is_null() {
                    return Err(failure("SenseVoice 模型初始化失败"));
                }
                Recognizer::Sense(ptr)
            }
            NEMOTRON => {
                let enc = cpath(dir, "encoder.int8.onnx")?;
                let dec = cpath(dir, "decoder.int8.onnx")?;
                let join = cpath(dir, "joiner.int8.onnx")?;
                let mut cfg = ffi::SherpaOnnxOnlineRecognizerConfig {
                    feat_config: feat,
                    ..Default::default()
                };
                cfg.model_config.tokens = tokens.as_ptr();
                cfg.model_config.num_threads = 4;
                cfg.model_config.transducer = ffi::SherpaOnnxOnlineTransducerModelConfig {
                    encoder: enc.as_ptr(),
                    decoder: dec.as_ptr(),
                    joiner: join.as_ptr(),
                };
                let ptr = unsafe { api.SherpaOnnxCreateOnlineRecognizer(&cfg) };
                if ptr.is_null() {
                    return Err(failure("Nemotron 模型初始化失败"));
                }
                Recognizer::Nemo(ptr)
            }
            _ => return Err(failure("未知的 sherpa-onnx 模型")),
        };
        Ok(Self { api, rec })
    }
}

type Shared = Arc<Mutex<Loaded>>;
pub struct Sherpa {
    id: BackendId,
    model: String,
    search: ModelSearch,
    loaded: Mutex<Option<(String, Shared)>>,
}
impl Sherpa {
    pub fn new(model: &str, search: &ModelSearch) -> Self {
        Self {
            id: BackendId::new(BackendKind::SherpaOnnx, model),
            model: model.into(),
            search: search.clone(),
            loaded: Mutex::new(None),
        }
    }
    fn model_dir(&self) -> Option<PathBuf> {
        let spec = smartvoice_asr::find_model(&self.model)?;
        smartvoice_asr::file_present(&spec, &self.search).map(|(path, _)| path)
    }
    fn load(&self, language: &str) -> Result<Shared, BackendError> {
        let key = if self.model == SENSEVOICE {
            language
        } else {
            "auto"
        };
        let mut cache = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((existing, loaded)) = cache.as_ref() {
            if existing == key {
                return Ok(loaded.clone());
            }
        }
        let dir = self
            .model_dir()
            .ok_or_else(|| AsrError::ModelMissing(self.model.clone()))?;
        let loaded = Arc::new(Mutex::new(Loaded::open(&self.model, &dir, key)?));
        *cache = Some((key.into(), loaded.clone()));
        Ok(loaded)
    }
}
fn language_for(model: &str, lang: &str) -> Result<&'static str, BackendError> {
    match (model, lang.to_ascii_lowercase().as_str()) {
        (_, "" | "auto") => Ok("auto"),
        (_, "zh" | "zh-cn" | "cmn" | "cmn-hans-cn") => Ok("zh"),
        (SENSEVOICE, "yue" | "zh-hk" | "yue-hant-hk") => Ok("yue"),
        (_, "en" | "en-us") => Ok("en"),
        (SENSEVOICE, "ja") => Ok("ja"),
        (SENSEVOICE, "ko") => Ok("ko"),
        _ => Err(failure(format!(
            "{model} 不支持当前语言 {lang}，请选择普通话或自动检测"
        ))),
    }
}
fn samples(pcm: &[i16]) -> Vec<f32> {
    pcm.iter().map(|&x| f32::from(x) / 32768.0).collect()
}
#[derive(serde::Deserialize)]
struct Recognition {
    text: String,
    #[serde(default, alias = "language")]
    lang: Option<String>,
}

fn read_text(
    ptr: *const std::ffi::c_char,
    free: unsafe extern "C" fn(*const std::ffi::c_char),
) -> Result<Recognition, BackendError> {
    if ptr.is_null() {
        return Err(failure("识别引擎没有返回结果"));
    }
    let data = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    let parsed = serde_json::from_slice::<Recognition>(data);
    unsafe { free(ptr) };
    let mut result = parsed.map_err(failure)?;
    result.text = result.text.trim().to_owned();
    result.lang = result
        .lang
        .map(|v| v.trim_matches(['<', '>', '|']).to_ascii_lowercase())
        .filter(|v| !v.is_empty() && v != "auto");
    Ok(result)
}
struct NemoStream {
    owner: Shared,
    ptr: *const ffi::SherpaOnnxOnlineStream,
    latest: Option<Hypothesis>,
    last: String,
}
unsafe impl Send for NemoStream {} // Only moved as a unit, accessed by one worker.
impl NemoStream {
    fn new(owner: Shared, language: &str) -> Result<Self, BackendError> {
        let lang = CString::new(language).map_err(failure)?;
        let ptr = {
            let r = owner.lock().unwrap_or_else(|e| e.into_inner());
            let Recognizer::Nemo(rec) = r.rec else {
                return Err(failure("当前模型不支持流式识别"));
            };
            let ptr = unsafe { r.api.SherpaOnnxCreateOnlineStream(rec) };
            if ptr.is_null() {
                return Err(failure("Nemotron 无法创建识别流"));
            }
            unsafe {
                r.api
                    .SherpaOnnxOnlineStreamSetOption(ptr, c"language".as_ptr(), lang.as_ptr())
            };
            ptr
        };
        Ok(Self {
            owner,
            ptr,
            latest: None,
            last: String::new(),
        })
    }
    fn decode(&mut self, pcm: &[f32], finish: bool) -> Result<(), BackendError> {
        let r = self.owner.lock().unwrap_or_else(|e| e.into_inner());
        let Recognizer::Nemo(rec) = r.rec else {
            unreachable!()
        };
        let started = Instant::now();
        unsafe {
            r.api.SherpaOnnxOnlineStreamAcceptWaveform(
                self.ptr,
                16000,
                pcm.as_ptr(),
                i32::try_from(pcm.len()).map_err(failure)?,
            );
            if finish {
                r.api.SherpaOnnxOnlineStreamInputFinished(self.ptr);
            }
            let mut decoded = false;
            while r.api.SherpaOnnxIsOnlineStreamReady(rec, self.ptr) != 0 {
                r.api.SherpaOnnxDecodeOnlineStream(rec, self.ptr);
                decoded = true;
            }
            if decoded || finish {
                let text = read_text(
                    r.api.SherpaOnnxGetOnlineStreamResultAsJson(rec, self.ptr),
                    r.api.SherpaOnnxDestroyOnlineStreamResultJson,
                )?;
                let text = text.text;
                if text != self.last {
                    self.last = text.clone();
                    self.latest = Some(Hypothesis {
                        region_start_ms: 0,
                        region_end_ms: None,
                        text,
                        is_final: finish,
                        model: NEMOTRON.into(),
                        decode_ms: started.elapsed().as_millis() as u64,
                    });
                }
            }
        }
        Ok(())
    }
}
impl Drop for NemoStream {
    fn drop(&mut self) {
        let r = self.owner.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { r.api.SherpaOnnxDestroyOnlineStream(self.ptr) };
    }
}
impl AsrStream for NemoStream {
    fn push_pcm(&mut self, frame: &[i16], _: u64) -> Result<(), BackendError> {
        self.decode(&samples(frame), false)
    }
    fn poll_hyp(&mut self) -> Result<Option<Hypothesis>, BackendError> {
        Ok(self.latest.take())
    }
    fn update_hotwords(&mut self, _: &HotwordDelta) {}
}

#[async_trait::async_trait]
impl AsrBackend for Sherpa {
    fn id(&self) -> &BackendId {
        &self.id
    }
    fn kind(&self) -> BackendKind {
        BackendKind::SherpaOnnx
    }
    fn capabilities(&self) -> AsrCaps {
        AsrCaps {
            hotwords: false,
            prompt: false,
            languages: if self.model == SENSEVOICE {
                vec!["zh", "yue", "en", "ja", "ko"]
            } else {
                vec!["zh", "en"]
            }
            .into_iter()
            .map(str::to_string)
            .collect(),
            stream: if self.model == NEMOTRON {
                StreamCap::Native
            } else {
                StreamCap::Rolling
            },
        }
    }
    async fn health(&self) -> BackendHealth {
        BackendHealth {
            state: if self.model_dir().is_some() && runtime_library().is_ok_and(|p| p.is_file()) {
                BackendState::Ready
            } else {
                BackendState::Unconfigured
            },
            progress: None,
            eta_ms: None,
            error: None,
        }
    }
    async fn prepare(&self, _: PrepareOpts) -> Result<(), BackendError> {
        self.load("auto")?;
        Ok(())
    }
    async fn unload(&self) -> Result<(), BackendError> {
        self.loaded.lock().unwrap_or_else(|e| e.into_inner()).take();
        Ok(())
    }
    fn abandon_stuck(&self) {
        self.loaded.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
    fn open_stream(&self, cfg: StreamConfig) -> Result<Box<dyn AsrStream>, BackendError> {
        let lang = language_for(&self.model, cfg.language.as_deref().unwrap_or("auto"))?;
        if self.model == NEMOTRON {
            return Ok(Box::new(NemoStream::new(self.load(lang)?, lang)?));
        }
        let dir = self
            .model_dir()
            .ok_or_else(|| AsrError::ModelMissing(self.model.clone()))?;
        // Keep draft inference on its worker, with a separate recognizer so a
        // window already decoding cannot block the full utterance on release.
        let mut recognizer = None;
        Ok(Box::new(
            crate::rolling::RollingStream::with_decoder(cfg, SENSEVOICE, move |pcm, _, _, _, _| {
                let loaded = recognizer.get_or_insert_with(|| Loaded::open(SENSEVOICE, &dir, lang));
                match loaded {
                    Ok(rec) => rec
                        .decode_sense(&samples(pcm))
                        .map(|r| r.text)
                        .unwrap_or_else(|err| {
                            eprintln!("smartvoice: SenseVoice draft failed: {err}");
                            String::new()
                        }),
                    Err(err) => {
                        eprintln!("smartvoice: SenseVoice draft unavailable: {err}");
                        String::new()
                    }
                }
            })
            .with_growing_context(),
        ))
    }
    async fn transcribe(&self, req: AsrRequest) -> Result<AsrResult, BackendError> {
        if req.sample_rate != 16000 {
            return Err(failure("本地模型需要 16 kHz 单声道音频"));
        }
        let started = Instant::now();
        let lang = language_for(&self.model, &req.language)?;
        let owner = self.load(lang)?;
        let pcm = samples(&req.pcm_i16);
        let result = if self.model == NEMOTRON {
            let mut stream = NemoStream::new(owner, lang)?;
            for frame in pcm.chunks(8960) {
                stream.decode(frame, false)?;
            }
            stream.decode(&[0.0; 16000], true)?;
            Recognition {
                text: stream.last.clone(),
                lang: None,
            }
        } else {
            let r = owner.lock().unwrap_or_else(|e| e.into_inner());
            r.decode_sense(&pcm)?
        };
        Ok(AsrResult {
            text: result.text,
            segments: Vec::new(),
            backend_id: self.id.0.clone(),
            used_fallback: false,
            timings: Timings {
                asr_ms: started.elapsed().as_millis() as u64,
                ..Timings::default()
            },
            detected_language: (lang != "auto").then(|| lang.to_owned()).or(result.lang),
        })
    }
}

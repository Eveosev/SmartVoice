// Generated with rust-bindgen 0.72.1 from k2-fsa/sherpa-onnx v2.0.3,
// sherpa-onnx/c-api/c-api.h (Apache-2.0). Keep in sync with the pinned runtime.

#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineTransducerModelConfig {
    pub encoder: *const ::std::os::raw::c_char,
    pub decoder: *const ::std::os::raw::c_char,
    pub joiner: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOnlineTransducerModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineParaformerModelConfig {
    pub encoder: *const ::std::os::raw::c_char,
    pub decoder: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOnlineParaformerModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineZipformer2CtcModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOnlineZipformer2CtcModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineNemoCtcModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOnlineNemoCtcModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineToneCtcModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOnlineToneCtcModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineModelConfig {
    pub transducer: SherpaOnnxOnlineTransducerModelConfig,
    pub paraformer: SherpaOnnxOnlineParaformerModelConfig,
    pub zipformer2_ctc: SherpaOnnxOnlineZipformer2CtcModelConfig,
    pub tokens: *const ::std::os::raw::c_char,
    pub num_threads: i32,
    pub provider: *const ::std::os::raw::c_char,
    pub debug: i32,
    pub model_type: *const ::std::os::raw::c_char,
    pub modeling_unit: *const ::std::os::raw::c_char,
    pub bpe_vocab: *const ::std::os::raw::c_char,
    pub tokens_buf: *const ::std::os::raw::c_char,
    pub tokens_buf_size: i32,
    pub nemo_ctc: SherpaOnnxOnlineNemoCtcModelConfig,
    pub t_one_ctc: SherpaOnnxOnlineToneCtcModelConfig,
}
impl Default for SherpaOnnxOnlineModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Default, Copy, Clone)]
pub struct SherpaOnnxFeatureConfig {
    pub sample_rate: i32,
    pub feature_dim: i32,
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineCtcFstDecoderConfig {
    pub graph: *const ::std::os::raw::c_char,
    pub max_active: i32,
}
impl Default for SherpaOnnxOnlineCtcFstDecoderConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineCtcFstDecoderConfig {
    pub graph: *const ::std::os::raw::c_char,
    pub max_active: i32,
}
impl Default for SherpaOnnxOfflineCtcFstDecoderConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxHomophoneReplacerConfig {
    pub dict_dir: *const ::std::os::raw::c_char,
    pub lexicon: *const ::std::os::raw::c_char,
    pub rule_fsts: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxHomophoneReplacerConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineRecognizerConfig {
    pub feat_config: SherpaOnnxFeatureConfig,
    pub model_config: SherpaOnnxOnlineModelConfig,
    pub decoding_method: *const ::std::os::raw::c_char,
    pub max_active_paths: i32,
    pub enable_endpoint: i32,
    pub rule1_min_trailing_silence: f32,
    pub rule2_min_trailing_silence: f32,
    pub rule3_min_utterance_length: f32,
    pub hotwords_file: *const ::std::os::raw::c_char,
    pub hotwords_score: f32,
    pub ctc_fst_decoder_config: SherpaOnnxOnlineCtcFstDecoderConfig,
    pub rule_fsts: *const ::std::os::raw::c_char,
    pub rule_fars: *const ::std::os::raw::c_char,
    pub blank_penalty: f32,
    pub hotwords_buf: *const ::std::os::raw::c_char,
    pub hotwords_buf_size: i32,
    pub hr: SherpaOnnxHomophoneReplacerConfig,
}
impl Default for SherpaOnnxOnlineRecognizerConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineRecognizer {
    _unused: [u8; 0],
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOnlineStream {
    _unused: [u8; 0],
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineTransducerModelConfig {
    pub encoder: *const ::std::os::raw::c_char,
    pub decoder: *const ::std::os::raw::c_char,
    pub joiner: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineTransducerModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineParaformerModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineParaformerModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineNemoEncDecCtcModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineNemoEncDecCtcModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineWhisperModelConfig {
    pub encoder: *const ::std::os::raw::c_char,
    pub decoder: *const ::std::os::raw::c_char,
    pub language: *const ::std::os::raw::c_char,
    pub task: *const ::std::os::raw::c_char,
    pub tail_paddings: i32,
    pub enable_token_timestamps: i32,
    pub enable_segment_timestamps: i32,
}
impl Default for SherpaOnnxOfflineWhisperModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineCanaryModelConfig {
    pub encoder: *const ::std::os::raw::c_char,
    pub decoder: *const ::std::os::raw::c_char,
    pub src_lang: *const ::std::os::raw::c_char,
    pub tgt_lang: *const ::std::os::raw::c_char,
    pub use_pnc: i32,
}
impl Default for SherpaOnnxOfflineCanaryModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineCohereTranscribeModelConfig {
    pub encoder: *const ::std::os::raw::c_char,
    pub decoder: *const ::std::os::raw::c_char,
    pub language: *const ::std::os::raw::c_char,
    pub use_punct: i32,
    pub use_itn: i32,
}
impl Default for SherpaOnnxOfflineCohereTranscribeModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineFireRedAsrModelConfig {
    pub encoder: *const ::std::os::raw::c_char,
    pub decoder: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineFireRedAsrModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineFireRedAsrCtcModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineFireRedAsrCtcModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineMoonshineModelConfig {
    pub preprocessor: *const ::std::os::raw::c_char,
    pub encoder: *const ::std::os::raw::c_char,
    pub uncached_decoder: *const ::std::os::raw::c_char,
    pub cached_decoder: *const ::std::os::raw::c_char,
    pub merged_decoder: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineMoonshineModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineTdnnModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineTdnnModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineLMConfig {
    pub model: *const ::std::os::raw::c_char,
    pub scale: f32,
}
impl Default for SherpaOnnxOfflineLMConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineSenseVoiceModelConfig {
    pub model: *const ::std::os::raw::c_char,
    pub language: *const ::std::os::raw::c_char,
    pub use_itn: i32,
}
impl Default for SherpaOnnxOfflineSenseVoiceModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineDolphinModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineDolphinModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineZipformerCtcModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineZipformerCtcModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineWenetCtcModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineWenetCtcModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineOmnilingualAsrCtcModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineOmnilingualAsrCtcModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineFunASRNanoModelConfig {
    pub encoder_adaptor: *const ::std::os::raw::c_char,
    pub llm: *const ::std::os::raw::c_char,
    pub embedding: *const ::std::os::raw::c_char,
    pub tokenizer: *const ::std::os::raw::c_char,
    pub system_prompt: *const ::std::os::raw::c_char,
    pub user_prompt: *const ::std::os::raw::c_char,
    pub max_new_tokens: i32,
    pub temperature: f32,
    pub top_p: f32,
    pub seed: i32,
    pub language: *const ::std::os::raw::c_char,
    pub itn: i32,
    pub hotwords: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineFunASRNanoModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineQwen3ASRModelConfig {
    pub conv_frontend: *const ::std::os::raw::c_char,
    pub encoder: *const ::std::os::raw::c_char,
    pub decoder: *const ::std::os::raw::c_char,
    pub tokenizer: *const ::std::os::raw::c_char,
    pub max_total_len: i32,
    pub max_new_tokens: i32,
    pub temperature: f32,
    pub top_p: f32,
    pub seed: i32,
    pub hotwords: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineQwen3ASRModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineMedAsrCtcModelConfig {
    pub model: *const ::std::os::raw::c_char,
}
impl Default for SherpaOnnxOfflineMedAsrCtcModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineModelConfig {
    pub transducer: SherpaOnnxOfflineTransducerModelConfig,
    pub paraformer: SherpaOnnxOfflineParaformerModelConfig,
    pub nemo_ctc: SherpaOnnxOfflineNemoEncDecCtcModelConfig,
    pub whisper: SherpaOnnxOfflineWhisperModelConfig,
    pub tdnn: SherpaOnnxOfflineTdnnModelConfig,
    pub tokens: *const ::std::os::raw::c_char,
    pub num_threads: i32,
    pub debug: i32,
    pub provider: *const ::std::os::raw::c_char,
    pub model_type: *const ::std::os::raw::c_char,
    pub modeling_unit: *const ::std::os::raw::c_char,
    pub bpe_vocab: *const ::std::os::raw::c_char,
    pub telespeech_ctc: *const ::std::os::raw::c_char,
    pub sense_voice: SherpaOnnxOfflineSenseVoiceModelConfig,
    pub moonshine: SherpaOnnxOfflineMoonshineModelConfig,
    pub fire_red_asr: SherpaOnnxOfflineFireRedAsrModelConfig,
    pub dolphin: SherpaOnnxOfflineDolphinModelConfig,
    pub zipformer_ctc: SherpaOnnxOfflineZipformerCtcModelConfig,
    pub canary: SherpaOnnxOfflineCanaryModelConfig,
    pub wenet_ctc: SherpaOnnxOfflineWenetCtcModelConfig,
    pub omnilingual: SherpaOnnxOfflineOmnilingualAsrCtcModelConfig,
    pub medasr: SherpaOnnxOfflineMedAsrCtcModelConfig,
    pub funasr_nano: SherpaOnnxOfflineFunASRNanoModelConfig,
    pub fire_red_asr_ctc: SherpaOnnxOfflineFireRedAsrCtcModelConfig,
    pub qwen3_asr: SherpaOnnxOfflineQwen3ASRModelConfig,
    pub cohere_transcribe: SherpaOnnxOfflineCohereTranscribeModelConfig,
}
impl Default for SherpaOnnxOfflineModelConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineRecognizerConfig {
    pub feat_config: SherpaOnnxFeatureConfig,
    pub model_config: SherpaOnnxOfflineModelConfig,
    pub lm_config: SherpaOnnxOfflineLMConfig,
    pub decoding_method: *const ::std::os::raw::c_char,
    pub max_active_paths: i32,
    pub hotwords_file: *const ::std::os::raw::c_char,
    pub hotwords_score: f32,
    pub rule_fsts: *const ::std::os::raw::c_char,
    pub rule_fars: *const ::std::os::raw::c_char,
    pub blank_penalty: f32,
    pub hr: SherpaOnnxHomophoneReplacerConfig,
    pub ctc_fst_decoder_config: SherpaOnnxOfflineCtcFstDecoderConfig,
}
impl Default for SherpaOnnxOfflineRecognizerConfig {
    fn default() -> Self {
        let mut s = ::std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            ::std::ptr::write_bytes(s.as_mut_ptr(), 0, 1);
            s.assume_init()
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineRecognizer {
    _unused: [u8; 0],
}
#[repr(C)]
#[derive(Copy, Clone)]
pub struct SherpaOnnxOfflineStream {
    _unused: [u8; 0],
}
pub struct Api {
    __library: ::libloading::Library,
    pub SherpaOnnxGetVersionStr: unsafe extern "C" fn() -> *const ::std::os::raw::c_char,
    pub SherpaOnnxCreateOnlineRecognizer: unsafe extern "C" fn(
        config: *const SherpaOnnxOnlineRecognizerConfig,
    )
        -> *const SherpaOnnxOnlineRecognizer,
    pub SherpaOnnxDestroyOnlineRecognizer:
        unsafe extern "C" fn(recognizer: *const SherpaOnnxOnlineRecognizer),
    pub SherpaOnnxCreateOnlineStream: unsafe extern "C" fn(
        recognizer: *const SherpaOnnxOnlineRecognizer,
    ) -> *const SherpaOnnxOnlineStream,
    pub SherpaOnnxDestroyOnlineStream: unsafe extern "C" fn(stream: *const SherpaOnnxOnlineStream),
    pub SherpaOnnxOnlineStreamAcceptWaveform: unsafe extern "C" fn(
        stream: *const SherpaOnnxOnlineStream,
        sample_rate: i32,
        samples: *const f32,
        n: i32,
    ),
    pub SherpaOnnxIsOnlineStreamReady: unsafe extern "C" fn(
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ) -> i32,
    pub SherpaOnnxDecodeOnlineStream: unsafe extern "C" fn(
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ),
    pub SherpaOnnxGetOnlineStreamResultAsJson:
        unsafe extern "C" fn(
            recognizer: *const SherpaOnnxOnlineRecognizer,
            stream: *const SherpaOnnxOnlineStream,
        ) -> *const ::std::os::raw::c_char,
    pub SherpaOnnxDestroyOnlineStreamResultJson:
        unsafe extern "C" fn(s: *const ::std::os::raw::c_char),
    pub SherpaOnnxOnlineStreamInputFinished:
        unsafe extern "C" fn(stream: *const SherpaOnnxOnlineStream),
    pub SherpaOnnxOnlineStreamSetOption: unsafe extern "C" fn(
        stream: *const SherpaOnnxOnlineStream,
        key: *const ::std::os::raw::c_char,
        value: *const ::std::os::raw::c_char,
    ),
    pub SherpaOnnxCreateOfflineRecognizer:
        unsafe extern "C" fn(
            config: *const SherpaOnnxOfflineRecognizerConfig,
        ) -> *const SherpaOnnxOfflineRecognizer,
    pub SherpaOnnxDestroyOfflineRecognizer:
        unsafe extern "C" fn(recognizer: *const SherpaOnnxOfflineRecognizer),
    pub SherpaOnnxCreateOfflineStream: unsafe extern "C" fn(
        recognizer: *const SherpaOnnxOfflineRecognizer,
    ) -> *const SherpaOnnxOfflineStream,
    pub SherpaOnnxDestroyOfflineStream:
        unsafe extern "C" fn(stream: *const SherpaOnnxOfflineStream),
    pub SherpaOnnxAcceptWaveformOffline: unsafe extern "C" fn(
        stream: *const SherpaOnnxOfflineStream,
        sample_rate: i32,
        samples: *const f32,
        n: i32,
    ),
    pub SherpaOnnxDecodeOfflineStream: unsafe extern "C" fn(
        recognizer: *const SherpaOnnxOfflineRecognizer,
        stream: *const SherpaOnnxOfflineStream,
    ),
    pub SherpaOnnxGetOfflineStreamResultAsJson:
        unsafe extern "C" fn(
            stream: *const SherpaOnnxOfflineStream,
        ) -> *const ::std::os::raw::c_char,
    pub SherpaOnnxDestroyOfflineStreamResultJson:
        unsafe extern "C" fn(s: *const ::std::os::raw::c_char),
}
impl Api {
    pub unsafe fn new<P>(path: P) -> Result<Self, ::libloading::Error>
    where
        P: AsRef<::std::ffi::OsStr>,
    {
        let library = ::libloading::Library::new(path)?;
        Self::from_library(library)
    }
    pub unsafe fn from_library<L>(library: L) -> Result<Self, ::libloading::Error>
    where
        L: Into<::libloading::Library>,
    {
        let __library = library.into();
        let SherpaOnnxGetVersionStr = __library
            .get(b"SherpaOnnxGetVersionStr\0")
            .map(|sym| *sym)?;
        let SherpaOnnxCreateOnlineRecognizer = __library
            .get(b"SherpaOnnxCreateOnlineRecognizer\0")
            .map(|sym| *sym)?;
        let SherpaOnnxDestroyOnlineRecognizer = __library
            .get(b"SherpaOnnxDestroyOnlineRecognizer\0")
            .map(|sym| *sym)?;
        let SherpaOnnxCreateOnlineStream = __library
            .get(b"SherpaOnnxCreateOnlineStream\0")
            .map(|sym| *sym)?;
        let SherpaOnnxDestroyOnlineStream = __library
            .get(b"SherpaOnnxDestroyOnlineStream\0")
            .map(|sym| *sym)?;
        let SherpaOnnxOnlineStreamAcceptWaveform = __library
            .get(b"SherpaOnnxOnlineStreamAcceptWaveform\0")
            .map(|sym| *sym)?;
        let SherpaOnnxIsOnlineStreamReady = __library
            .get(b"SherpaOnnxIsOnlineStreamReady\0")
            .map(|sym| *sym)?;
        let SherpaOnnxDecodeOnlineStream = __library
            .get(b"SherpaOnnxDecodeOnlineStream\0")
            .map(|sym| *sym)?;
        let SherpaOnnxGetOnlineStreamResultAsJson = __library
            .get(b"SherpaOnnxGetOnlineStreamResultAsJson\0")
            .map(|sym| *sym)?;
        let SherpaOnnxDestroyOnlineStreamResultJson = __library
            .get(b"SherpaOnnxDestroyOnlineStreamResultJson\0")
            .map(|sym| *sym)?;
        let SherpaOnnxOnlineStreamInputFinished = __library
            .get(b"SherpaOnnxOnlineStreamInputFinished\0")
            .map(|sym| *sym)?;
        let SherpaOnnxOnlineStreamSetOption = __library
            .get(b"SherpaOnnxOnlineStreamSetOption\0")
            .map(|sym| *sym)?;
        let SherpaOnnxCreateOfflineRecognizer = __library
            .get(b"SherpaOnnxCreateOfflineRecognizer\0")
            .map(|sym| *sym)?;
        let SherpaOnnxDestroyOfflineRecognizer = __library
            .get(b"SherpaOnnxDestroyOfflineRecognizer\0")
            .map(|sym| *sym)?;
        let SherpaOnnxCreateOfflineStream = __library
            .get(b"SherpaOnnxCreateOfflineStream\0")
            .map(|sym| *sym)?;
        let SherpaOnnxDestroyOfflineStream = __library
            .get(b"SherpaOnnxDestroyOfflineStream\0")
            .map(|sym| *sym)?;
        let SherpaOnnxAcceptWaveformOffline = __library
            .get(b"SherpaOnnxAcceptWaveformOffline\0")
            .map(|sym| *sym)?;
        let SherpaOnnxDecodeOfflineStream = __library
            .get(b"SherpaOnnxDecodeOfflineStream\0")
            .map(|sym| *sym)?;
        let SherpaOnnxGetOfflineStreamResultAsJson = __library
            .get(b"SherpaOnnxGetOfflineStreamResultAsJson\0")
            .map(|sym| *sym)?;
        let SherpaOnnxDestroyOfflineStreamResultJson = __library
            .get(b"SherpaOnnxDestroyOfflineStreamResultJson\0")
            .map(|sym| *sym)?;
        Ok(Api {
            __library,
            SherpaOnnxGetVersionStr,
            SherpaOnnxCreateOnlineRecognizer,
            SherpaOnnxDestroyOnlineRecognizer,
            SherpaOnnxCreateOnlineStream,
            SherpaOnnxDestroyOnlineStream,
            SherpaOnnxOnlineStreamAcceptWaveform,
            SherpaOnnxIsOnlineStreamReady,
            SherpaOnnxDecodeOnlineStream,
            SherpaOnnxGetOnlineStreamResultAsJson,
            SherpaOnnxDestroyOnlineStreamResultJson,
            SherpaOnnxOnlineStreamInputFinished,
            SherpaOnnxOnlineStreamSetOption,
            SherpaOnnxCreateOfflineRecognizer,
            SherpaOnnxDestroyOfflineRecognizer,
            SherpaOnnxCreateOfflineStream,
            SherpaOnnxDestroyOfflineStream,
            SherpaOnnxAcceptWaveformOffline,
            SherpaOnnxDecodeOfflineStream,
            SherpaOnnxGetOfflineStreamResultAsJson,
            SherpaOnnxDestroyOfflineStreamResultJson,
        })
    }
    pub unsafe fn SherpaOnnxGetVersionStr(&self) -> *const ::std::os::raw::c_char {
        (self.SherpaOnnxGetVersionStr)()
    }
    pub unsafe fn SherpaOnnxCreateOnlineRecognizer(
        &self,
        config: *const SherpaOnnxOnlineRecognizerConfig,
    ) -> *const SherpaOnnxOnlineRecognizer {
        (self.SherpaOnnxCreateOnlineRecognizer)(config)
    }
    pub unsafe fn SherpaOnnxDestroyOnlineRecognizer(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
    ) {
        (self.SherpaOnnxDestroyOnlineRecognizer)(recognizer)
    }
    pub unsafe fn SherpaOnnxCreateOnlineStream(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
    ) -> *const SherpaOnnxOnlineStream {
        (self.SherpaOnnxCreateOnlineStream)(recognizer)
    }
    pub unsafe fn SherpaOnnxDestroyOnlineStream(&self, stream: *const SherpaOnnxOnlineStream) {
        (self.SherpaOnnxDestroyOnlineStream)(stream)
    }
    pub unsafe fn SherpaOnnxOnlineStreamAcceptWaveform(
        &self,
        stream: *const SherpaOnnxOnlineStream,
        sample_rate: i32,
        samples: *const f32,
        n: i32,
    ) {
        (self.SherpaOnnxOnlineStreamAcceptWaveform)(stream, sample_rate, samples, n)
    }
    pub unsafe fn SherpaOnnxIsOnlineStreamReady(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ) -> i32 {
        (self.SherpaOnnxIsOnlineStreamReady)(recognizer, stream)
    }
    pub unsafe fn SherpaOnnxDecodeOnlineStream(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ) {
        (self.SherpaOnnxDecodeOnlineStream)(recognizer, stream)
    }
    pub unsafe fn SherpaOnnxGetOnlineStreamResultAsJson(
        &self,
        recognizer: *const SherpaOnnxOnlineRecognizer,
        stream: *const SherpaOnnxOnlineStream,
    ) -> *const ::std::os::raw::c_char {
        (self.SherpaOnnxGetOnlineStreamResultAsJson)(recognizer, stream)
    }
    pub unsafe fn SherpaOnnxDestroyOnlineStreamResultJson(&self, s: *const ::std::os::raw::c_char) {
        (self.SherpaOnnxDestroyOnlineStreamResultJson)(s)
    }
    pub unsafe fn SherpaOnnxOnlineStreamInputFinished(
        &self,
        stream: *const SherpaOnnxOnlineStream,
    ) {
        (self.SherpaOnnxOnlineStreamInputFinished)(stream)
    }
    pub unsafe fn SherpaOnnxOnlineStreamSetOption(
        &self,
        stream: *const SherpaOnnxOnlineStream,
        key: *const ::std::os::raw::c_char,
        value: *const ::std::os::raw::c_char,
    ) {
        (self.SherpaOnnxOnlineStreamSetOption)(stream, key, value)
    }
    pub unsafe fn SherpaOnnxCreateOfflineRecognizer(
        &self,
        config: *const SherpaOnnxOfflineRecognizerConfig,
    ) -> *const SherpaOnnxOfflineRecognizer {
        (self.SherpaOnnxCreateOfflineRecognizer)(config)
    }
    pub unsafe fn SherpaOnnxDestroyOfflineRecognizer(
        &self,
        recognizer: *const SherpaOnnxOfflineRecognizer,
    ) {
        (self.SherpaOnnxDestroyOfflineRecognizer)(recognizer)
    }
    pub unsafe fn SherpaOnnxCreateOfflineStream(
        &self,
        recognizer: *const SherpaOnnxOfflineRecognizer,
    ) -> *const SherpaOnnxOfflineStream {
        (self.SherpaOnnxCreateOfflineStream)(recognizer)
    }
    pub unsafe fn SherpaOnnxDestroyOfflineStream(&self, stream: *const SherpaOnnxOfflineStream) {
        (self.SherpaOnnxDestroyOfflineStream)(stream)
    }
    pub unsafe fn SherpaOnnxAcceptWaveformOffline(
        &self,
        stream: *const SherpaOnnxOfflineStream,
        sample_rate: i32,
        samples: *const f32,
        n: i32,
    ) {
        (self.SherpaOnnxAcceptWaveformOffline)(stream, sample_rate, samples, n)
    }
    pub unsafe fn SherpaOnnxDecodeOfflineStream(
        &self,
        recognizer: *const SherpaOnnxOfflineRecognizer,
        stream: *const SherpaOnnxOfflineStream,
    ) {
        (self.SherpaOnnxDecodeOfflineStream)(recognizer, stream)
    }
    pub unsafe fn SherpaOnnxGetOfflineStreamResultAsJson(
        &self,
        stream: *const SherpaOnnxOfflineStream,
    ) -> *const ::std::os::raw::c_char {
        (self.SherpaOnnxGetOfflineStreamResultAsJson)(stream)
    }
    pub unsafe fn SherpaOnnxDestroyOfflineStreamResultJson(
        &self,
        s: *const ::std::os::raw::c_char,
    ) {
        (self.SherpaOnnxDestroyOfflineStreamResultJson)(s)
    }
}

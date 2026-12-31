#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Image,
    Video,
    Speech,
    Transcription,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kinds {
    pub image: bool,
    pub image_edit: bool,
    pub video: bool,
    pub speech: bool,
    pub transcription: bool,
}

impl Kinds {
    pub fn serves(self, operation: Operation) -> bool {
        match operation {
            Operation::Image => self.image,
            Operation::Video => self.video,
            Operation::Speech => self.speech,
            Operation::Transcription => self.transcription,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Base {
    AsIs,
    FalImage,
    Strip(&'static str),
    Append(&'static str),
}

#[derive(Debug)]
pub struct Vendor {
    pub catalog: &'static str,
    pub aimux: &'static str,
    pub options: &'static str,
    pub kinds: Kinds,
    pub base: Base,
    pub format: Option<&'static str>,
}

impl Vendor {
    pub fn statements(&self, edit: bool) -> Vec<(Operation, &'static str, &'static str)> {
        let mut statements = Vec::with_capacity(5);
        if self.kinds.image {
            statements.push((Operation::Image, "image", "generate"));
            if edit {
                statements.push((Operation::Image, "image", "edit"));
            }
        }
        if self.kinds.video {
            statements.push((Operation::Video, "video", "generate"));
        }
        if self.kinds.speech {
            statements.push((Operation::Speech, "speech", "synthesize"));
        }
        if self.kinds.transcription {
            statements.push((Operation::Transcription, "speech", "transcribe"));
        }
        statements
    }
}

const fn kinds(image: bool, video: bool, speech: bool, transcription: bool) -> Kinds {
    Kinds {
        image,
        image_edit: image,
        video,
        speech,
        transcription,
    }
}

const fn generate_only(image: bool, video: bool, speech: bool, transcription: bool) -> Kinds {
    Kinds {
        image,
        image_edit: false,
        video,
        speech,
        transcription,
    }
}

pub static VENDORS: &[Vendor] = &[
    Vendor {
        catalog: "openai",
        aimux: "openai",
        options: "openai",
        kinds: kinds(true, false, true, true),
        base: Base::AsIs,
        format: Some("outputFormat"),
    },
    Vendor {
        catalog: "openai-codex",
        aimux: "codex",
        options: "codex",
        kinds: kinds(true, false, false, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "google",
        aimux: "google",
        options: "google",
        kinds: kinds(true, true, true, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "xai",
        aimux: "xai",
        options: "xai",
        kinds: kinds(false, true, true, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "grok-build",
        aimux: "xai",
        options: "xai",
        kinds: kinds(false, true, true, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "elevenlabs",
        aimux: "elevenlabs",
        options: "elevenlabs",
        kinds: kinds(false, false, true, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "fal",
        aimux: "fal",
        options: "fal",
        kinds: kinds(true, true, false, true),
        base: Base::FalImage,
        format: Some("outputFormat"),
    },
    Vendor {
        catalog: "deepgram",
        aimux: "deepgram",
        options: "deepgram",
        kinds: kinds(false, false, false, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "assemblyai",
        aimux: "assemblyai",
        options: "assemblyai",
        kinds: kinds(false, false, false, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "cartesia",
        aimux: "cartesia",
        options: "cartesia",
        kinds: kinds(false, false, true, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "gladia",
        aimux: "gladia",
        options: "gladia",
        kinds: kinds(false, false, false, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "groq",
        aimux: "groq",
        options: "groq",
        kinds: kinds(false, false, false, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "replicate",
        aimux: "replicate",
        options: "replicate",
        kinds: kinds(true, true, false, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "stability-ai",
        aimux: "stability",
        options: "stability",
        kinds: generate_only(true, false, false, false),
        base: Base::Strip("/v2beta"),
        format: Some("output_format"),
    },
    Vendor {
        catalog: "recraft",
        aimux: "recraft",
        options: "recraft",
        kinds: generate_only(true, false, false, false),
        base: Base::Append("/v1"),
        format: None,
    },
    Vendor {
        catalog: "black-forest-labs",
        aimux: "black_forest_labs",
        options: "blackForestLabs",
        kinds: kinds(true, false, false, false),
        base: Base::AsIs,
        format: Some("outputFormat"),
    },
    Vendor {
        catalog: "luma-ai",
        aimux: "luma",
        options: "luma",
        kinds: generate_only(true, false, false, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "runway",
        aimux: "runwayml",
        options: "runwayml",
        kinds: kinds(false, true, false, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "kling",
        aimux: "klingai",
        options: "klingai",
        kinds: kinds(false, true, false, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "hume-ai",
        aimux: "hume",
        options: "hume",
        kinds: kinds(false, false, true, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "mistral-ai",
        aimux: "mistral",
        options: "mistral",
        kinds: kinds(false, false, true, true),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "rev-ai",
        aimux: "revai",
        options: "revai",
        kinds: kinds(false, false, false, true),
        base: Base::Strip("/speechtotext/v1"),
        format: None,
    },
    Vendor {
        catalog: "minimax",
        aimux: "minimax",
        options: "minimax",
        kinds: generate_only(true, true, false, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "minimax-cn",
        aimux: "minimax_cn",
        options: "minimax",
        kinds: generate_only(true, true, false, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "minimax-coding-plan",
        aimux: "minimax_coding_plan",
        options: "minimax",
        kinds: generate_only(true, true, false, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "minimax-cn-coding-plan",
        aimux: "minimax_cn_coding_plan",
        options: "minimax",
        kinds: generate_only(true, true, false, false),
        base: Base::AsIs,
        format: None,
    },
    Vendor {
        catalog: "bytedance",
        aimux: "bytedance",
        options: "bytedance",
        kinds: kinds(true, true, false, false),
        base: Base::AsIs,
        format: None,
    },
];

pub fn vendor(provider_id: &str) -> Option<&'static Vendor> {
    VENDORS.iter().find(|vendor| vendor.catalog == provider_id)
}

fn eligible_for_fallback(provider_id: &str) -> bool {
    uuid::Uuid::parse_str(provider_id).is_ok_and(|id| id.to_string() == provider_id)
        || provider_id == "dimcode-api-oauth"
        || provider_id == "aihubmix"
        || provider_id == "zenmux"
}

use dim_agent_types::in_word_family;

fn is_ark_video_model(model_id: &str) -> bool {
    in_word_family(model_id, "seedance")
}

fn is_seedream_image_model(model_id: &str) -> bool {
    in_word_family(model_id, "seedream")
}

const CODEX_IMAGE_IDS: &[&str] = &[
    "gpt-image-2",
    "gpt-image-2.5-flare",
    "gpt-image-2.5-flare-2026-09-08",
    "gpt-image-2.5-sunburst",
    "gpt-image-2.5-sunburst-2026-09-08",
];

const MINIMAX_NATIVE_IMAGE_IDS: &[&str] = &["MiniMax-H3-Image", "MiniMax-H3-Image-Highspeed"];

const MINIMAX_NATIVE_VIDEO_IDS: &[&str] = &[
    "MiniMax-H3",
    "MiniMax-H3-Highspeed",
    "MiniMax-H3-Lite",
    "MiniMax-H3-Max",
];

const AIHUBMIX_INLINE_IMAGE_MODELS: &[&str] = &[
    "agnes-image-2.1-flash",
    "doubao-seedream-4-0",
    "doubao-seedream-4-5",
    "doubao-seedream-5-0-flash",
    "doubao-seedream-5-0-lite",
    "ernie-image-turbo",
    "flux-2-flex",
    "flux-2-pro",
    "gemini-2.5-flash-image",
    "gemini-2.5-flash-image-preview",
    "gemini-3.1-flash-image-preview",
    "gpt-image-1",
    "mai-image-2.5",
    "mai-image-2.5-flash",
    "mai-image-2.5-pro",
    "mai-image-2.6",
    "mai-image-2.6-flash",
    "musesteamer-air-image",
    "qwen-image",
    "qwen-image-2.0",
    "qwen-image-2.0-pro",
    "qwen-image-2.1-pro",
    "qwen-image-2.1-turbo",
    "qwen-image-edit",
    "qwen-image-max",
    "wan2.6-t2i",
    "wan2.7-image",
    "wan2.7-image-pro",
];

fn catalog_image_verified(provider_id: &str, model_id: &str) -> bool {
    const AIHUBMIX_NOT_FOUND: &[&str] = &["dall-e-3", "gpt-image-1-mini", "gpt-image-test"];
    let tail = model_id.rsplit('/').next().unwrap_or(model_id);
    if provider_id == "aihubmix" && AIHUBMIX_NOT_FOUND.contains(&tail) {
        return false;
    }
    if tail.starts_with("gpt-image-") || tail.starts_with("chatgpt-image-") {
        return true;
    }
    provider_id == "aihubmix" && AIHUBMIX_INLINE_IMAGE_MODELS.contains(&tail)
}

pub(crate) fn answers_inline_bytes_by_default(model_id: &str) -> bool {
    let tail = model_id.rsplit('/').next().unwrap_or(model_id);
    tail.starts_with("gpt-image-") || tail.starts_with("chatgpt-image-")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Package {
    Preset(&'static str),
    Codex,
    OpenaiCompatible,
}

#[derive(Clone, Copy, Debug)]
pub struct Binding {
    pub package: Package,
    pub options: &'static str,
    pub base: Base,
    pub image_edit: bool,
    pub format: Option<&'static str>,
    pub no_retry: bool,
    pub credential_header: Option<&'static str>,
}

impl Vendor {
    pub fn binding(&self) -> Binding {
        Binding {
            package: if self.aimux == "codex" {
                Package::Codex
            } else {
                Package::Preset(self.aimux)
            },
            options: self.options,
            base: self.base,
            image_edit: self.kinds.image_edit,
            format: self.format,
            no_retry: self.aimux == "codex",
            credential_header: match self.aimux {
                "minimax" | "minimax_cn" | "minimax_coding_plan" | "minimax_cn_coding_plan" => {
                    Some("x-api-key")
                }
                _ => None,
            },
        }
    }
}

fn is_minimax_row(vendor: &Vendor) -> bool {
    matches!(
        vendor.aimux,
        "minimax" | "minimax_cn" | "minimax_coding_plan" | "minimax_cn_coding_plan"
    )
}

fn minimax_row_serves(operation: Operation, model_id: &str) -> bool {
    match operation {
        Operation::Image => MINIMAX_NATIVE_IMAGE_IDS.contains(&model_id),
        Operation::Video => MINIMAX_NATIVE_VIDEO_IDS.contains(&model_id),
        Operation::Speech | Operation::Transcription => false,
    }
}

pub fn binding(
    provider_id: &str,
    model_id: &str,
    protocol: Option<dim_agent_types::ModelProtocol>,
    operation: Operation,
) -> Result<Binding, dim_modality::AdapterError> {
    let compatible = matches!(
        protocol,
        None | Some(dim_agent_types::ModelProtocol::OpenaiCompatible)
    );
    if let Some(vendor) = vendor(provider_id) {
        if !vendor.kinds.serves(operation) {
            return Err(dim_modality::AdapterError::unavailable(format!(
                "The {provider_id} provider serves no {}",
                statement(operation)
            )));
        }
        if is_minimax_row(vendor) && !minimax_row_serves(operation, model_id) {
            return Err(dim_modality::AdapterError::unavailable(format!(
                "The {provider_id} provider serves the `{model_id}` model's {} through no native route",
                statement(operation)
            )));
        }
        if vendor.aimux == "codex" && !CODEX_IMAGE_IDS.contains(&model_id) {
            return Err(dim_modality::AdapterError::unavailable(format!(
                "The {provider_id} provider serves the `{model_id}` model's {} through no native route",
                statement(operation)
            )));
        }
        return Ok(vendor.binding());
    }
    if !eligible_for_fallback(provider_id) {
        return Err(dim_modality::AdapterError::unavailable(format!(
            "The {provider_id} provider serves no {}",
            statement(operation)
        )));
    }
    let binding = match (compatible, operation) {
        (true, Operation::Video)
            if is_ark_video_model(model_id) && provider_id == "dimcode-api-oauth" =>
        {
            Binding {
                package: Package::Preset("bytedance"),
                options: "bytedance",
                base: Base::AsIs,
                image_edit: false,
                format: None,
                no_retry: true,
                credential_header: None,
            }
        }
        (true, Operation::Video) if is_ark_video_model(model_id) => {
            return Err(dim_modality::AdapterError::unavailable(format!(
                "The `{model_id}` model's video generation needs its provider's own route"
            )));
        }
        (true, Operation::Image) if provider_id == "dimcode-api-oauth" => Binding {
            package: Package::Preset("openai"),
            options: "openai",
            base: Base::AsIs,
            image_edit: true,
            format: Some("outputFormat"),
            no_retry: true,
            credential_header: None,
        },
        (true, Operation::Image)
            if answers_inline_bytes_by_default(model_id)
                && provider_id != "dimcode-api-oauth"
                && provider_id != "aihubmix"
                && provider_id != "zenmux" =>
        {
            return Err(dim_modality::AdapterError::unavailable(format!(
                "The `{model_id}` model's image generation has no verified response contract on this provider"
            )));
        }
        (true, Operation::Image) if is_seedream_image_model(model_id) => {
            return Err(dim_modality::AdapterError::unavailable(format!(
                "The `{model_id}` model's image generation needs its provider's own route"
            )));
        }
        (true, Operation::Image)
            if (provider_id == "aihubmix" || provider_id == "zenmux")
                && !catalog_image_verified(provider_id, model_id) =>
        {
            return Err(dim_modality::AdapterError::unavailable(format!(
                "The `{model_id}` model's image endpoint does not document the inline response shape this binding reads"
            )));
        }
        (true, Operation::Image) => Binding {
            package: Package::OpenaiCompatible,
            options: "openaiCompatible",
            base: Base::AsIs,
            image_edit: true,
            format: Some("output_format"),
            no_retry: false,
            credential_header: None,
        },
        (true, Operation::Video) => Binding {
            package: Package::OpenaiCompatible,
            options: "openaiCompatible",
            base: Base::AsIs,
            image_edit: false,
            format: None,
            no_retry: false,
            credential_header: None,
        },
        (true, Operation::Speech) | (true, Operation::Transcription) => Binding {
            package: Package::Preset("openai"),
            options: "openai",
            base: Base::AsIs,
            image_edit: false,
            format: None,
            no_retry: false,
            credential_header: None,
        },
        (false, _) => {
            return Err(dim_modality::AdapterError::unavailable(format!(
                "No adapter row serves the provider `{provider_id}`"
            )));
        }
    };
    Ok(binding)
}

fn statement(operation: Operation) -> &'static str {
    match operation {
        Operation::Image => "image",
        Operation::Video => "video.generate",
        Operation::Speech => "speech.synthesize",
        Operation::Transcription => "speech.transcribe",
    }
}

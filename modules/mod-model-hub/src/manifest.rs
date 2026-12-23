use std::path::{Path, PathBuf};

use crate::{ModelAssetId, ModelMirror};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFileSpec {
    pub filename: &'static str,
    pub rel_subdir: &'static str,
    pub modelscope_url: &'static str,
    pub hf_url: &'static str,
    pub custom_rel_path: &'static str,
    pub expected_sha256: Option<&'static str>,
    pub expected_size_bytes: u64,
}

impl ModelFileSpec {
    pub fn target_path(&self, models_dir: &Path) -> PathBuf {
        models_dir.join(self.rel_subdir).join(self.filename)
    }

    pub fn part_path(&self, models_dir: &Path) -> PathBuf {
        part_path_for(&self.target_path(models_dir))
    }
}

pub(crate) fn part_path_for(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

const PPOCRV5_FILES: [ModelFileSpec; 3] = [
    ModelFileSpec {
        filename: "det_mobile.onnx",
        rel_subdir: "ppocrv5",
        modelscope_url: "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx",
        hf_url: "https://huggingface.co/RapidAI/RapidOCR/resolve/main/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx",
        custom_rel_path: "ppocrv5/det_mobile.onnx",
        expected_sha256: None,
        expected_size_bytes: 4_800_000,
    },
    ModelFileSpec {
        filename: "rec_mobile.onnx",
        rel_subdir: "ppocrv5",
        modelscope_url: "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx",
        hf_url: "https://huggingface.co/RapidAI/RapidOCR/resolve/main/onnx/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx",
        custom_rel_path: "ppocrv5/rec_mobile.onnx",
        expected_sha256: None,
        expected_size_bytes: 16_000_000,
    },
    ModelFileSpec {
        filename: "cls_mobile.onnx",
        rel_subdir: "ppocrv5",
        modelscope_url: "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
        hf_url: "https://huggingface.co/RapidAI/RapidOCR/resolve/main/onnx/PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
        custom_rel_path: "ppocrv5/cls_mobile.onnx",
        expected_sha256: None,
        expected_size_bytes: 580_000,
    },
];

const HYMT3_FILES: [ModelFileSpec; 1] = [ModelFileSpec {
    filename: "Hy-MT3-1.8B-Q4_K_M.gguf",
    rel_subdir: "hymt3",
    modelscope_url: "https://modelscope.cn/models/Tencent-Hunyuan/Hy-MT3-1.8B-GGUF/resolve/master/Hy-MT3-1.8B-Q4_K_M.gguf",
    hf_url: "https://huggingface.co/Tencent-Hunyuan/Hy-MT3-1.8B-GGUF/resolve/main/Hy-MT3-1.8B-Q4_K_M.gguf",
    custom_rel_path: "hymt3/Hy-MT3-1.8B-Q4_K_M.gguf",
    expected_sha256: Some("bae6e591103654ff43ef0de7d1492f6e6df1f955505f6bb2cc52e86fc399a942"),
    expected_size_bytes: 1_348_432_160,
}];

const HYMT2_FILES: [ModelFileSpec; 1] = [ModelFileSpec {
    filename: "Hy-MT2-1.8B-2Bit.gguf",
    rel_subdir: "hymt2",
    modelscope_url: "https://modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-2bit-GGUF/resolve/master/Hy-MT2-1.8B-2Bit.gguf",
    hf_url: "https://huggingface.co/Tencent-Hunyuan/Hy-MT2-1.8B-2bit-GGUF/resolve/main/Hy-MT2-1.8B-2Bit.gguf",
    custom_rel_path: "hymt2/Hy-MT2-1.8B-2Bit.gguf",
    expected_sha256: None,
    expected_size_bytes: 600_500_000,
}];

pub fn asset_files(id: ModelAssetId) -> &'static [ModelFileSpec] {
    match id {
        ModelAssetId::PpOcrV5Mobile => &PPOCRV5_FILES,
        ModelAssetId::HyMt3Q4Km => &HYMT3_FILES,
        ModelAssetId::HyMt2Light2Bit => &HYMT2_FILES,
    }
}

pub fn resolve_download_url(
    spec: &ModelFileSpec,
    mirror: ModelMirror,
    custom_base: Option<&str>,
) -> String {
    match mirror {
        ModelMirror::ModelScope => spec.modelscope_url.to_string(),
        ModelMirror::HuggingFace => spec.hf_url.to_string(),
        ModelMirror::Custom => {
            let trimmed = custom_base
                .map(|raw| raw.trim().trim_end_matches('/'))
                .unwrap_or("");
            if trimmed.is_empty() {
                spec.modelscope_url.to_string()
            } else {
                format!("{trimmed}/{}", spec.custom_rel_path.trim_start_matches('/'))
            }
        }
    }
}

pub(crate) fn source_label_for(mirror: ModelMirror, custom_base: Option<&str>) -> String {
    match mirror {
        ModelMirror::ModelScope => "ModelScope".to_string(),
        ModelMirror::HuggingFace => "Hugging Face".to_string(),
        ModelMirror::Custom => {
            let has_custom = custom_base
                .map(|raw| !raw.trim().trim_end_matches('/').is_empty())
                .unwrap_or(false);
            if has_custom {
                "自定义镜像".to_string()
            } else {
                "ModelScope".to_string()
            }
        }
    }
}

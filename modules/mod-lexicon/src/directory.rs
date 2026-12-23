use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy)]
pub struct CategoryDef {
    pub name: &'static str,
    pub subs: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct DomainDef {
    pub name: &'static str,
    pub categories: &'static [CategoryDef],
}

pub const LEXICON_DIRECTORY: &[DomainDef] = &[
    DomainDef {
        name: "设计",
        categories: &[
            CategoryDef {
                name: "视觉设计",
                subs: &["印刷效果", "图形构成", "光影效果"],
            },
            CategoryDef {
                name: "UI设计",
                subs: &["图标", "加载状态"],
            },
            CategoryDef {
                name: "交互设计",
                subs: &["信息呈现", "操作反馈"],
            },
            CategoryDef {
                name: "动效设计",
                subs: &["转场", "微交互"],
            },
        ],
    },
    DomainDef {
        name: "产品",
        categories: &[
            CategoryDef {
                name: "产品机制",
                subs: &["收藏机制", "权限管理"],
            },
            CategoryDef {
                name: "功能设计",
                subs: &["搜索", "内容管理"],
            },
            CategoryDef {
                name: "用户体验",
                subs: &["状态反馈", "错误恢复"],
            },
        ],
    },
    DomainDef {
        name: "商业",
        categories: &[
            CategoryDef {
                name: "商业模式",
                subs: &["平台抽佣", "订阅"],
            },
            CategoryDef {
                name: "定价",
                subs: &["计费方式", "优惠"],
            },
            CategoryDef {
                name: "运营",
                subs: &["支付清算", "售后处理"],
            },
        ],
    },
    DomainDef {
        name: "增长",
        categories: &[
            CategoryDef {
                name: "数据分析",
                subs: &["事件采集", "行为指标"],
            },
            CategoryDef {
                name: "获客",
                subs: &["渠道", "投放"],
            },
            CategoryDef {
                name: "转化",
                subs: &["转化漏斗", "留存"],
            },
        ],
    },
    DomainDef {
        name: "技术",
        categories: &[
            CategoryDef {
                name: "前端",
                subs: &["事件处理", "状态管理"],
            },
            CategoryDef {
                name: "后端",
                subs: &["接口设计", "数据存储"],
            },
            CategoryDef {
                name: "架构",
                subs: &["检索", "一致性"],
            },
        ],
    },
    DomainDef {
        name: "AI",
        categories: &[
            CategoryDef {
                name: "模型",
                subs: &["推理", "嵌入"],
            },
            CategoryDef {
                name: "智能体",
                subs: &["工具调用", "记忆"],
            },
            CategoryDef {
                name: "生成技术",
                subs: &["知识增强", "图像生成"],
            },
        ],
    },
    DomainDef {
        name: "内容创作",
        categories: &[
            CategoryDef {
                name: "品牌",
                subs: &["品牌识别", "文案"],
            },
            CategoryDef {
                name: "摄影",
                subs: &["构图", "布光"],
            },
            CategoryDef {
                name: "视频",
                subs: &["剪辑", "调色"],
            },
            CategoryDef {
                name: "音频",
                subs: &["录音", "混音"],
            },
        ],
    },
];

pub fn domain_names() -> Vec<&'static str> {
    LEXICON_DIRECTORY.iter().map(|d| d.name).collect()
}

pub fn category_names(domain: &str) -> Vec<&'static str> {
    LEXICON_DIRECTORY
        .iter()
        .find(|d| d.name == domain)
        .map(|d| d.categories.iter().map(|c| c.name).collect())
        .unwrap_or_default()
}

pub fn subcategory_names(domain: &str, category: &str) -> Vec<&'static str> {
    LEXICON_DIRECTORY
        .iter()
        .find(|d| d.name == domain)
        .and_then(|d| d.categories.iter().find(|c| c.name == category))
        .map(|c| c.subs.to_vec())
        .unwrap_or_default()
}

pub fn default_path_for_domain(domain: &str) -> [String; 3] {
    let def = LEXICON_DIRECTORY
        .iter()
        .find(|d| d.name == domain)
        .unwrap_or(&LEXICON_DIRECTORY[0]);
    let cat = &def.categories[0];
    let sub = cat.subs[0];
    [def.name.into(), cat.name.into(), sub.into()]
}

pub fn format_path(path: &[String]) -> String {
    path.iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
}

pub fn normalize_path(raw: &[String]) -> [String; 3] {
    let d_raw = raw.first().map(|s| s.trim()).unwrap_or("");
    let c_raw = raw.get(1).map(|s| s.trim()).unwrap_or("");
    let s_raw = raw.get(2).map(|s| s.trim()).unwrap_or("");

    if let Some(domain) = LEXICON_DIRECTORY
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(d_raw) || d.name == d_raw)
    {
        let cat = domain
            .categories
            .iter()
            .find(|c| c.name == c_raw)
            .unwrap_or(&domain.categories[0]);
        let sub = cat
            .subs
            .iter()
            .copied()
            .find(|s| *s == s_raw)
            .unwrap_or("");
        return [domain.name.into(), cat.name.into(), sub.into()];
    }

    // 兼容模型偶尔把二级或三级放第一位，或旧版自由 domain 字段
    let joined = raw.join(" ");
    infer_path_from_legacy_domain(&joined)
}

pub fn infer_path_from_legacy_domain(raw_domain: &str) -> [String; 3] {
    let d = raw_domain.trim();
    if d.is_empty() {
        return default_path_for_domain("产品");
    }
    for dom in LEXICON_DIRECTORY {
        if d.contains(dom.name) {
            for cat in dom.categories {
                if d.contains(cat.name) {
                    for sub in cat.subs {
                        if d.contains(sub) {
                            return [dom.name.into(), cat.name.into(), (*sub).into()];
                        }
                    }
                    return [dom.name.into(), cat.name.into(), cat.subs[0].into()];
                }
            }
            return default_path_for_domain(dom.name);
        }
    }
    let lower = d.to_ascii_lowercase();
    if d.contains("支付") || d.contains("清分") || d.contains("结算") || d.contains("账") {
        return ["商业".into(), "运营".into(), "支付清算".into()];
    }
    if d.contains("售后") || d.contains("退款") || d.contains("拒付") {
        return ["商业".into(), "运营".into(), "售后处理".into()];
    }
    if d.contains("定价") || d.contains("抽佣") || d.contains("商业") || d.contains("授权") {
        return ["商业".into(), "商业模式".into(), "平台抽佣".into()];
    }
    if lower.contains("ui") || d.contains("交互") || d.contains("动效") || d.contains("图标") {
        return ["设计".into(), "交互设计".into(), "操作反馈".into()];
    }
    if d.contains("视觉") || d.contains("印刷") || d.contains("平面") || d.contains("图形") {
        return ["设计".into(), "视觉设计".into(), "印刷效果".into()];
    }
    if d.contains("增长") || d.contains("转化") || d.contains("留存") || d.contains("埋点") || d.contains("指标") {
        return ["增长".into(), "数据分析".into(), "行为指标".into()];
    }
    if lower.contains("ai") || d.contains("模型") || d.contains("智能体") || lower.contains("rag") {
        return ["AI".into(), "生成技术".into(), "知识增强".into()];
    }
    if d.contains("前端") || d.contains("后端") || d.contains("架构") || d.contains("工程") || d.contains("开发") {
        return ["技术".into(), "后端".into(), "接口设计".into()];
    }
    if d.contains("视频") || d.contains("剪辑") || d.contains("摄影") || d.contains("音频") || d.contains("品牌") {
        return ["内容创作".into(), "视频".into(), "剪辑".into()];
    }
    default_path_for_domain("产品")
}

pub fn directory_json_value() -> Value {
    let mut root = Map::new();
    for dom in LEXICON_DIRECTORY {
        let mut cats = Map::new();
        for cat in dom.categories {
            let subs = cat
                .subs
                .iter()
                .map(|s| Value::String((*s).to_string()))
                .collect();
            cats.insert(cat.name.to_string(), Value::Array(subs));
        }
        root.insert(dom.name.to_string(), Value::Object(cats));
    }
    Value::Object(root)
}

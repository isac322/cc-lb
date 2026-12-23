use std::collections::{HashMap, hash_map::Entry};

use cc_lb_storage_api::UpstreamKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Support;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Catalog {
    kind: UpstreamKind,
    // An ambiguous alias or duplicate descriptor cannot prove a restriction.
    models: HashMap<String, Option<usize>>,
    descriptors: Vec<Descriptor>,
}

#[derive(Debug, Serialize, Deserialize)]
enum Descriptor {
    Listed,
    Codex {
        input: Names,
        effort: Names,
        reasoning_summary: Option<bool>,
    },
    Anthropic(Box<AnthropicCapabilities>),
    Gemini {
        methods: Names,
        thinking: Option<bool>,
    },
    CodeAssist {
        images: Option<bool>,
    },
    Xai {
        input: Names,
        output: Names,
        effort: Names,
    },
    Muse {
        input: Names,
        output: Names,
    },
}

type Names = Option<Box<[String]>>;

impl Catalog {
    pub(super) fn parse(kind: UpstreamKind, body: &Value) -> Option<Self> {
        use UpstreamKind::*;
        if body.get("error").is_some_and(|error| !error.is_null()) {
            return None;
        }
        let mut catalog = Self {
            kind,
            models: HashMap::new(),
            descriptors: Vec::new(),
        };
        if kind == GeminiOauth
            && let Some(models) = body.get("models").and_then(Value::as_object)
        {
            for (id, row) in models {
                if row.is_object() {
                    catalog.insert(
                        gemini_id(id),
                        std::iter::empty(),
                        Descriptor::CodeAssist {
                            images: row.get("supportsImages").and_then(Value::as_bool),
                        },
                    );
                }
            }
            return (models.is_empty() || !catalog.models.is_empty()).then_some(catalog);
        }

        let native = body.get("models").and_then(Value::as_array);
        let data = body.get("data").and_then(Value::as_array);
        let rows = match kind {
            OpenaiOauth | XaiApiKey | XaiOauth => native.or(data)?,
            GeminiApiKey | GeminiOauth | VertexApiKey | VertexCredential => native?,
            OpenaiApiKey | AnthropicApiKey | AnthropicOauth | MuseApiKey | MuseOauth => data?,
        };
        for row in rows {
            match kind {
                OpenaiOauth if native.is_some() => {
                    let Some(id) = text(row.get("slug")).or_else(|| text(row.get("id"))) else {
                        continue;
                    };
                    catalog.insert(
                        id,
                        std::iter::empty(),
                        Descriptor::Codex {
                            input: names(row.get("input_modalities"), Value::as_str),
                            effort: names(row.get("supported_reasoning_levels"), |level| {
                                level.get("effort").and_then(Value::as_str)
                            }),
                            reasoning_summary: row
                                .get("supports_reasoning_summary_parameter")
                                .and_then(Value::as_bool),
                        },
                    );
                }
                AnthropicApiKey | AnthropicOauth => {
                    let Some(id) = text(row.get("id")) else {
                        continue;
                    };
                    catalog.insert(
                        id,
                        std::iter::empty(),
                        Descriptor::Anthropic(Box::new(AnthropicCapabilities::parse(row))),
                    );
                }
                GeminiApiKey | GeminiOauth | VertexApiKey | VertexCredential => {
                    let Some(id) = text(row.get("name")) else {
                        continue;
                    };
                    catalog.insert(
                        gemini_id(id),
                        text(row.get("baseModelId")),
                        Descriptor::Gemini {
                            methods: names(row.get("supportedGenerationMethods"), Value::as_str),
                            thinking: row.get("thinking").and_then(Value::as_bool),
                        },
                    );
                }
                XaiApiKey | XaiOauth => {
                    let Some(id) = text(row.get("id")) else {
                        continue;
                    };
                    catalog.insert(
                        id,
                        elements(row.get("aliases")).filter_map(Value::as_str),
                        Descriptor::Xai {
                            input: names(row.get("input_modalities"), Value::as_str),
                            output: names(row.get("output_modalities"), Value::as_str),
                            effort: names(
                                row.pointer("/capabilities/reasoning_effort"),
                                Value::as_str,
                            ),
                        },
                    );
                }
                MuseApiKey | MuseOauth => {
                    let Some(id) = text(row.get("id")) else {
                        continue;
                    };
                    // `/v1/models` lists ids only. The Muse Code listing adds
                    // the modalities under its client key.
                    let modalities = row.pointer("/metadata/muse-code/modalities");
                    let names_of = |key: &str| {
                        names(
                            modalities.and_then(|modalities| modalities.get(key)),
                            Value::as_str,
                        )
                    };
                    catalog.insert(
                        id,
                        std::iter::empty(),
                        Descriptor::Muse {
                            input: names_of("input"),
                            output: names_of("output"),
                        },
                    );
                }
                OpenaiApiKey | OpenaiOauth => {
                    if let Some(id) = text(row.get("id")) {
                        catalog.insert(id, std::iter::empty(), Descriptor::Listed);
                    }
                }
            }
        }
        (rows.is_empty() || !catalog.models.is_empty()).then_some(catalog)
    }

    fn insert<'a>(
        &mut self,
        id: &str,
        aliases: impl IntoIterator<Item = &'a str>,
        descriptor: Descriptor,
    ) {
        if id.is_empty() {
            return;
        }
        let index = self.descriptors.len();
        self.descriptors.push(descriptor);
        self.index(id, index);
        for alias in aliases {
            if !alias.is_empty() && alias != id {
                self.index(alias, index);
            }
        }
    }

    fn index(&mut self, id: &str, index: usize) {
        match self.models.entry(id.to_owned()) {
            Entry::Vacant(slot) => {
                slot.insert(Some(index));
            }
            Entry::Occupied(slot) if *slot.get() == Some(index) => {}
            Entry::Occupied(mut slot) => {
                *slot.get_mut() = None;
            }
        }
    }

    pub(super) fn assess(&self, model: &str, operation: &str, body: Option<&Value>) -> Support {
        use UpstreamKind::*;
        let (scope, model) = match self.kind {
            AnthropicApiKey | AnthropicOauth => ("/anthropic", model),
            OpenaiApiKey | OpenaiOauth => ("/openai", model),
            GeminiApiKey | GeminiOauth | VertexApiKey | VertexCredential => {
                ("/gemini", gemini_id(model))
            }
            XaiApiKey | XaiOauth => ("/xai", model),
            MuseApiKey | MuseOauth => ("/muse", model),
        };
        let operation = operation
            .strip_prefix(scope)
            .filter(|path| path.starts_with('/'))
            .unwrap_or(operation);
        // Catalogs can omit accessible aliases or cover only a subset of endpoints.
        let Some(index) = self.models.get(model).copied().flatten() else {
            return Support::Unknown;
        };
        self.descriptors
            .get(index)
            .map_or(Support::Unknown, |descriptor| {
                descriptor.assess(operation, body)
            })
    }

    pub(super) fn same_model(&self, a: &str, b: &str) -> bool {
        self.models.get(a).copied().flatten().is_some_and(|index| {
            self.descriptors.get(index).is_some()
                && self.models.get(b).copied().flatten() == Some(index)
        })
    }

    pub(super) fn assess_codex_entry(
        entry: &Value,
        operation: &str,
        body: Option<&Value>,
    ) -> Support {
        assess_codex(
            operation,
            body.unwrap_or(&Value::Null),
            |name| contains_wire_name(entry.get("input_modalities"), name, Value::as_str),
            |name| {
                contains_wire_name(entry.get("supported_reasoning_levels"), name, |level| {
                    level.get("effort").and_then(Value::as_str)
                })
            },
            entry
                .get("supports_reasoning_summary_parameter")
                .and_then(Value::as_bool),
        )
        .unwrap_or(Support::Unknown)
    }
}

impl Descriptor {
    fn assess(&self, operation: &str, body: Option<&Value>) -> Support {
        let body = body.unwrap_or(&Value::Null);
        let mut evidence = Evidence::default();
        match self {
            Self::Listed => {
                return assess_codex(operation, body, |_| None, |_| None, None)
                    .unwrap_or(Support::Supported);
            }
            Self::Codex {
                input,
                effort,
                reasoning_summary,
            } => {
                return assess_codex(
                    operation,
                    body,
                    |name| contains_name(input, name),
                    |name| contains_name(effort, name),
                    *reasoning_summary,
                )
                .unwrap_or(Support::Unknown);
            }
            Self::Anthropic(capabilities) => {
                if capabilities.retired {
                    return Support::Unsupported;
                }
                match operation {
                    "/v1/messages" => capabilities.assess_message(body, &mut evidence),
                    "/v1/messages/batches" => evidence.record(capabilities.batch),
                    _ => {}
                }
            }
            Self::Gemini { methods, thinking } => {
                let Some(method) = gemini_method(operation) else {
                    return Support::Unknown;
                };
                evidence.record(methods.as_ref().map(|methods| {
                    methods.iter().any(|name| {
                        name == method
                            || match method {
                                "streamGenerateContent" => name == "generateContent",
                                "batchEmbedContents" => name == "embedContent",
                                _ => false,
                            }
                    })
                }));
                if matches!(method, "generateContent" | "streamGenerateContent")
                    && requests_gemini_thinking(body)
                {
                    evidence.record(*thinking);
                }
            }
            Self::CodeAssist { images } => {
                if !matches!(
                    gemini_method(operation),
                    Some("generateContent" | "streamGenerateContent")
                ) {
                    return Support::Unknown;
                }
                if gemini_image_input(body) {
                    evidence.record(*images);
                }
            }
            Self::Xai {
                input,
                output,
                effort,
            } => match operation {
                "/v1/responses" => {
                    evidence.requested_name(effort, text(body.pointer("/reasoning/effort")));
                    evidence.input_modalities(
                        |name| contains_name(input, name),
                        responses_content(body),
                        "input_image",
                        "input_audio",
                    );
                }
                "/v1/chat/completions" => {
                    evidence.requested_name(effort, text(body.get("reasoning_effort")));
                    evidence.input_modalities(
                        |name| contains_name(input, name),
                        message_content(body),
                        "image_url",
                        "input_audio",
                    );
                    evidence.requested_name(output, Some("text"));
                }
                "/v1/images/generations" => evidence.requested_name(output, Some("image")),
                "/v1/images/edits" => {
                    evidence.requested_name(input, Some("image"));
                    evidence.requested_name(output, Some("image"));
                }
                _ => {}
            },
            Self::Muse { input, output } => match operation {
                "/v1/responses" => evidence.input_modalities(
                    |name| contains_name(input, name),
                    responses_content(body),
                    "input_image",
                    "input_audio",
                ),
                "/v1/chat/completions" => evidence.input_modalities(
                    |name| contains_name(input, name),
                    message_content(body),
                    "image_url",
                    "input_audio",
                ),
                "/v1/messages" => evidence.input_modalities(
                    |name| contains_name(input, name),
                    message_content(body),
                    "image",
                    "input_audio",
                ),
                "/v1/images/generations" | "/v1/images/edits" => {
                    evidence.requested_name(output, Some("image"));
                }
                "/v1/3d/generation" => evidence.requested_name(output, Some("3d")),
                _ => {}
            },
        }
        evidence.finish()
    }
}

fn assess_codex(
    operation: &str,
    body: &Value,
    input: impl Fn(&str) -> Option<bool>,
    effort: impl Fn(&str) -> Option<bool>,
    reasoning_summary: Option<bool>,
) -> Option<Support> {
    let operation = operation
        .strip_prefix("/openai")
        .filter(|path| path.starts_with('/'))
        .unwrap_or(operation);
    let mut evidence = Evidence::default();
    match operation {
        "/v1/responses" | "/v1/responses/compact" | "/backend-api/codex/responses" => {
            if let Some(name) = text(body.pointer("/reasoning/effort")) {
                evidence.record(effort(name));
            }
            if body
                .pointer("/reasoning/summary")
                .is_some_and(Value::is_string)
            {
                evidence.record(reasoning_summary);
            }
            evidence.input_modalities(input, responses_content(body), "input_image", "input_audio");
        }
        "/v1/chat/completions" => {
            if let Some(name) = text(body.get("reasoning_effort")) {
                evidence.record(effort(name));
            }
            // Only user message images survive the Chat-to-Responses adapter.
            let image = elements(body.get("messages"))
                .filter(|message| {
                    message
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("user")
                        == "user"
                })
                .flat_map(|message| elements(message.get("content")))
                .any(|part| part.get("type").and_then(Value::as_str) == Some("image_url"));
            if image {
                evidence.record(input("image"));
            }
        }
        _ => return None,
    }
    Some(evidence.finish())
}

#[derive(Debug, Serialize, Deserialize)]
struct AnthropicCapabilities {
    retired: bool,
    batch: Option<bool>,
    image: Option<bool>,
    pdf: Option<bool>,
    citations: Option<bool>,
    structured: Option<bool>,
    thinking: Option<bool>,
    thinking_types: Flags,
    effort: Option<bool>,
    effort_levels: Flags,
    server_tools: Flags,
    context_management: Option<bool>,
    context_strategies: Flags,
    async_tools: Option<bool>,
}

type Flags = Box<[(String, bool)]>;

impl AnthropicCapabilities {
    fn parse(row: &Value) -> Self {
        let capabilities = &row["capabilities"];
        let flag = |key| supported(capabilities.get(key));
        Self {
            retired: row.get("lifecycle").and_then(Value::as_str) == Some("retired"),
            batch: flag("batch"),
            image: flag("image_input"),
            pdf: flag("pdf_input"),
            citations: flag("citations"),
            structured: flag("structured_outputs"),
            thinking: flag("thinking"),
            thinking_types: flags(capabilities.pointer("/thinking/types")),
            effort: flag("effort"),
            effort_levels: flags(capabilities.get("effort")),
            server_tools: flags(capabilities.get("server_tools")),
            context_management: flag("context_management"),
            context_strategies: flags(capabilities.get("context_management")),
            async_tools: flag("async_tools"),
        }
    }

    fn assess_message(&self, body: &Value, evidence: &mut Evidence) {
        if let Some(thinking) = text(body.pointer("/thinking/type")) {
            let enabled = matches!(thinking, "enabled" | "adaptive");
            evidence.record(
                flag_named(&self.thinking_types, thinking)
                    .or((enabled && self.thinking == Some(false)).then_some(false)),
            );
        }
        if let Some(effort) = text(body.pointer("/output_config/effort")) {
            evidence.record(
                flag_named(&self.effort_levels, effort)
                    .or((self.effort == Some(false)).then_some(false)),
            );
        }
        if ["/output_config/format/type", "/output_format/type"]
            .iter()
            .any(|path| body.pointer(path).and_then(Value::as_str) == Some("json_schema"))
        {
            evidence.record(self.structured);
        }
        for tool in elements(body.get("tools")) {
            if tool.get("strict").and_then(Value::as_bool) == Some(true) {
                evidence.record(self.structured);
            }
            if let Some(kind) = text(tool.get("type")) {
                for category in ["code_execution", "web_search"] {
                    if kind
                        .strip_prefix(category)
                        .is_some_and(|suffix| suffix.starts_with('_'))
                    {
                        // The descriptor only says whether any version is accepted.
                        evidence.record(
                            flag_named(&self.server_tools, category).filter(|supported| !supported),
                        );
                    }
                }
                if kind == "wait_20261101" {
                    evidence.record(self.async_tools);
                }
            }
        }
        for edit in elements(body.pointer("/context_management/edits")) {
            if let Some(strategy) = text(edit.get("type")) {
                evidence.record(
                    flag_named(&self.context_strategies, strategy)
                        .or((self.context_management == Some(false)).then_some(false)),
                );
            }
        }
        let blocks = message_content(body).chain(elements(body.get("system")));
        for block in blocks {
            match text(block.get("type")) {
                Some("image") => evidence.record(self.image),
                Some("document") => {
                    if block.pointer("/source/media_type").and_then(Value::as_str)
                        == Some("application/pdf")
                    {
                        evidence.record(self.pdf);
                    }
                    if block.pointer("/citations/enabled").and_then(Value::as_bool) == Some(true) {
                        evidence.record(self.citations);
                    }
                }
                Some("tool_result") => {
                    if block.get("status").and_then(Value::as_str) == Some("running") {
                        evidence.record(self.async_tools);
                    }
                    for block in elements(block.get("content")) {
                        if text(block.get("type")) == Some("image") {
                            evidence.record(self.image);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Default)]
struct Evidence {
    missing: bool,
    rejected: bool,
}

impl Evidence {
    fn record(&mut self, supported: Option<bool>) {
        self.missing |= supported.is_none();
        self.rejected |= supported == Some(false);
    }

    fn requested_name(&mut self, available: &Names, name: Option<&str>) {
        if let Some(name) = name {
            self.record(contains_name(available, name));
        }
    }

    fn input_modalities<'a>(
        &mut self,
        input: impl Fn(&str) -> Option<bool>,
        content: impl Iterator<Item = &'a Value>,
        image: &str,
        audio: &str,
    ) {
        let mut saw_image = false;
        let mut saw_audio = false;
        for part in content {
            if let Some(kind) = text(part.get("type")) {
                if !saw_image && kind == image {
                    self.record(input("image"));
                    saw_image = true;
                } else if !saw_audio && kind == audio {
                    self.record(input("audio"));
                    saw_audio = true;
                }
            }
            if self.rejected || (saw_image && saw_audio) {
                break;
            }
        }
    }

    fn finish(self) -> Support {
        if self.rejected {
            Support::Unsupported
        } else if self.missing {
            Support::Unknown
        } else {
            Support::Supported
        }
    }
}

fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn elements(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}

fn names(value: Option<&Value>, field: impl Fn(&Value) -> Option<&str>) -> Names {
    value?
        .as_array()?
        .iter()
        .map(|item| {
            field(item)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
        .collect::<Option<_>>()
}

fn contains_name(available: &Names, name: &str) -> Option<bool> {
    available
        .as_ref()
        .map(|names| names.iter().any(|value| value == name))
}

fn contains_wire_name(
    value: Option<&Value>,
    name: &str,
    field: impl Fn(&Value) -> Option<&str>,
) -> Option<bool> {
    let mut found = false;
    for item in value?.as_array()? {
        let candidate = field(item).filter(|candidate| !candidate.is_empty())?;
        found |= candidate == name;
    }
    Some(found)
}

fn supported(value: Option<&Value>) -> Option<bool> {
    value?.get("supported")?.as_bool()
}

fn flags(object: Option<&Value>) -> Flags {
    object
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| supported(Some(value)).map(|flag| (key.clone(), flag)))
        .collect()
}

fn flag_named(flags: &[(String, bool)], name: &str) -> Option<bool> {
    flags
        .iter()
        .find_map(|(key, value)| (key == name).then_some(*value))
}

fn message_content(body: &Value) -> impl Iterator<Item = &Value> {
    elements(body.get("messages")).flat_map(|message| elements(message.get("content")))
}

fn responses_content(body: &Value) -> impl Iterator<Item = &Value> {
    elements(body.get("input")).flat_map(|item| {
        std::iter::once(item)
            .chain(elements(item.get("content")))
            .chain(elements(item.get("output")))
    })
}

fn gemini_id(id: &str) -> &str {
    if id.starts_with("models/tunedModels/") {
        return id;
    }
    id.strip_prefix("models/").unwrap_or(id)
}

fn gemini_method(operation: &str) -> Option<&str> {
    if operation == "/v1beta/cachedContents" {
        return Some("createCachedContent");
    }
    if matches!(
        operation,
        "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
            | "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent"
            | "/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
    ) {
        return Some("bidiGenerateContent");
    }
    let (model, method) = operation
        .strip_prefix("/v1beta/models/")
        .or_else(|| operation.strip_prefix("/v1/models/"))?
        .rsplit_once(':')?;
    (!model.is_empty() && !method.is_empty()).then_some(method)
}

fn requests_gemini_thinking(body: &Value) -> bool {
    let Some(thinking) = body.pointer("/generationConfig/thinkingConfig") else {
        return false;
    };
    thinking.get("includeThoughts").and_then(Value::as_bool) == Some(true)
        || thinking
            .get("thinkingBudget")
            .and_then(Value::as_i64)
            .is_some_and(|budget| budget == -1 || budget > 0)
        || text(thinking.get("thinkingLevel"))
            .is_some_and(|level| matches!(level, "MINIMAL" | "LOW" | "MEDIUM" | "HIGH"))
}

fn gemini_image_input(body: &Value) -> bool {
    elements(body.get("contents"))
        .flat_map(|content| elements(content.get("parts")))
        .any(|part| {
            ["/inlineData/mimeType", "/fileData/mimeType"]
                .iter()
                .any(|path| text(part.pointer(path)).is_some_and(|mime| mime.starts_with("image/")))
        })
}

#[cfg(test)]
mod tests;

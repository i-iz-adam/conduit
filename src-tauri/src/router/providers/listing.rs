//! Parsers for each provider's "list models" response. Pure functions over JSON so every wire shape is unit-tested
//! without a network. Providers disagree on almost everything (OpenAI wraps the list in `data`, Together returns a bare
//! array, Gemini calls the id `name` and prefixes `models/`), so each parser only reads what the provider actually
//! publishes and leaves the rest `None` ("unknown") for the classifier to decide.

use super::DiscoveredModel;
use serde_json::Value;

fn s(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|t| !t.is_empty()).map(String::from)
}

fn int(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str().and_then(|t| t.trim().parse().ok())).filter(|n| *n > 0)
}

fn strings(v: &Value) -> Option<Vec<String>> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|t| t.to_lowercase())).collect())
}

fn price_is_zero(v: &Value) -> Option<bool> {
    let n = v.as_f64().or_else(|| v.as_str().and_then(|t| t.trim().parse::<f64>().ok()))?;
    Some(n == 0.0)
}

/// OpenAI-style listings and their many dialects (OpenRouter, GitHub Models catalog, Mistral, Together, Fireworks, Groq...).
pub fn parse_openai_list(v: &Value) -> Vec<DiscoveredModel> {
    let items = v["data"].as_array().or_else(|| v.as_array()).or_else(|| v["models"].as_array());
    let Some(items) = items else { return vec![] };
    let mut out: Vec<DiscoveredModel> = Vec::new();
    for it in items {
        // A bare string list is legal too.
        let (id, obj) = match it {
            Value::String(t) => (t.trim().to_string(), &Value::Null),
            _ => (s(&it["id"]).or_else(|| s(&it["name"])).unwrap_or_default(), it),
        };
        if id.is_empty() || out.iter().any(|m| m.id == id) {
            continue;
        }
        let name = s(&obj["display_name"]).or_else(|| s(&obj["name"])).filter(|n| *n != id).unwrap_or_else(|| id.clone());
        let context = [&obj["context_length"], &obj["context_window"], &obj["max_context_length"], &obj["max_model_len"], &obj["input_token_limit"], &obj["limits"]["max_input_tokens"], &obj["top_provider"]["context_length"]]
            .into_iter()
            .find_map(int);

        // Tool support: OpenRouter lists supported parameters, the GitHub catalog lists capabilities, Fireworks a flag.
        let tools = strings(&obj["supported_parameters"])
            .map(|p| p.iter().any(|x| x == "tools"))
            .or_else(|| strings(&obj["capabilities"]).map(|c| c.iter().any(|x| x.contains("tool"))))
            .or_else(|| obj["supports_tools"].as_bool())
            .or_else(|| obj["capabilities"]["function_calling"].as_bool());

        let vision = strings(&obj["architecture"]["input_modalities"])
            .or_else(|| strings(&obj["supported_input_modalities"]))
            .map(|m| m.iter().any(|x| x == "image"))
            .or_else(|| obj["capabilities"]["vision"].as_bool())
            .or_else(|| obj["supports_image_input"].as_bool());

        // "Is this a text-chat model?" where the provider says so explicitly.
        let chat = obj["capabilities"]["completion_chat"]
            .as_bool()
            .or_else(|| obj["supports_chat"].as_bool())
            .or_else(|| s(&obj["type"]).map(|t| t.eq_ignore_ascii_case("chat") || t.eq_ignore_ascii_case("language")))
            .or_else(|| strings(&obj["architecture"]["output_modalities"]).map(|m| m.iter().any(|x| x == "text")))
            .or_else(|| strings(&obj["supported_output_modalities"]).map(|m| m.iter().any(|x| x == "text")));

        let free = match (price_is_zero(&obj["pricing"]["prompt"]), price_is_zero(&obj["pricing"]["completion"])) {
            (Some(a), Some(b)) => Some(a && b),
            _ => None,
        };
        out.push(DiscoveredModel { id, name, context, tools, vision, free, chat });
    }
    out
}

/// Returns the models plus the next page token, if any.
pub fn parse_gemini_page(v: &Value) -> (Vec<DiscoveredModel>, Option<String>) {
    let mut out = Vec::new();
    for m in v["models"].as_array().into_iter().flatten() {
        let Some(id) = s(&m["name"]).map(|n| n.trim_start_matches("models/").to_string()) else { continue };
        let chat = strings(&m["supportedGenerationMethods"]).map(|g| g.iter().any(|x| x == "generatecontent"));
        out.push(DiscoveredModel { name: s(&m["displayName"]).unwrap_or_else(|| id.clone()), id, context: int(&m["inputTokenLimit"]), tools: None, vision: None, free: None, chat });
    }
    (out, s(&v["nextPageToken"]))
}

/// Returns the models plus the cursor for the next page (`after_id`), if the API says there is one.
pub fn parse_anthropic_page(v: &Value) -> (Vec<DiscoveredModel>, Option<String>) {
    let mut out = Vec::new();
    for m in v["data"].as_array().into_iter().flatten() {
        let Some(id) = s(&m["id"]) else { continue };
        out.push(DiscoveredModel { name: s(&m["display_name"]).unwrap_or_else(|| id.clone()), id, context: None, tools: Some(true), vision: Some(true), free: None, chat: Some(true) });
    }
    let next = if v["has_more"].as_bool().unwrap_or(false) { s(&v["last_id"]) } else { None };
    (out, next)
}

pub fn parse_ollama_tags(v: &Value) -> Vec<DiscoveredModel> {
    v["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| s(&m["name"]).or_else(|| s(&m["model"])))
        .map(|id| DiscoveredModel::bare(id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_openai_listing_wraps_ids_in_data() {
        let m = parse_openai_list(&json!({"object":"list","data":[{"id":"gpt-x","object":"model"},{"id":"gpt-x"},{"id":""},{"id":"o-y"}]}));
        assert_eq!(m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gpt-x", "o-y"], "duplicates and blanks are dropped");
        assert_eq!((m[0].tools, m[0].chat, m[0].context), (None, None, None));
    }

    #[test]
    fn together_style_bare_array_and_type_field() {
        let m = parse_openai_list(&json!([{"id":"meta/llama","display_name":"Llama","type":"chat","context_length":131072},{"id":"bge","type":"embedding"}]));
        assert_eq!((m[0].name.as_str(), m[0].chat, m[0].context), ("Llama", Some(true), Some(131072)));
        assert_eq!(m[1].chat, Some(false));
    }

    #[test]
    fn openrouter_exposes_price_tools_vision_and_output_modality() {
        let m = parse_openai_list(&json!({"data":[
            {"id":"a/free-model:free","name":"A: Free","context_length":65536,"pricing":{"prompt":"0","completion":"0"},
             "supported_parameters":["tools","temperature"],"architecture":{"input_modalities":["text","image"],"output_modalities":["text"]}},
            {"id":"b/paid","pricing":{"prompt":"0.000001","completion":"0.000002"},"supported_parameters":["temperature"]},
            {"id":"c/imagegen","architecture":{"output_modalities":["image"]}}]}));
        assert_eq!((m[0].free, m[0].tools, m[0].vision, m[0].chat, m[0].name.as_str()), (Some(true), Some(true), Some(true), Some(true), "A: Free"));
        assert_eq!((m[1].free, m[1].tools), (Some(false), Some(false)));
        assert_eq!(m[2].chat, Some(false));
    }

    #[test]
    fn github_models_catalog_uses_capabilities_and_limits() {
        let m = parse_openai_list(&json!([{"id":"openai/gpt-4.1","name":"OpenAI GPT-4.1","capabilities":["streaming","tool-calling"],"limits":{"max_input_tokens":1048576},"supported_input_modalities":["text","image"],"supported_output_modalities":["text"]}]));
        assert_eq!((m[0].tools, m[0].vision, m[0].context, m[0].chat), (Some(true), Some(true), Some(1048576), Some(true)));
    }

    #[test]
    fn mistral_capabilities_object() {
        let m = parse_openai_list(&json!({"data":[{"id":"mistral-embed","capabilities":{"completion_chat":false}},{"id":"mistral-small-latest","capabilities":{"completion_chat":true,"function_calling":true,"vision":false},"max_context_length":32768}]}));
        assert_eq!((m[0].chat, m[1].chat, m[1].tools, m[1].vision, m[1].context), (Some(false), Some(true), Some(true), Some(false), Some(32768)));
    }

    #[test]
    fn unusable_shapes_give_an_empty_list_not_a_panic() {
        assert!(parse_openai_list(&json!({"error":"nope"})).is_empty());
        assert!(parse_openai_list(&json!(null)).is_empty());
    }

    #[test]
    fn gemini_strips_the_prefix_and_keeps_only_generate_capable_models() {
        let (m, next) = parse_gemini_page(&json!({"models":[
            {"name":"models/gemini-x","displayName":"Gemini X","inputTokenLimit":1048576,"supportedGenerationMethods":["generateContent","countTokens"]},
            {"name":"models/text-embedding-y","supportedGenerationMethods":["embedContent"]}],"nextPageToken":"p2"}));
        assert_eq!((m[0].id.as_str(), m[0].name.as_str(), m[0].chat, m[0].context), ("gemini-x", "Gemini X", Some(true), Some(1048576)));
        assert_eq!((m[1].chat, next.as_deref()), (Some(false), Some("p2")));
    }

    #[test]
    fn anthropic_pages_follow_last_id_only_when_has_more() {
        let (m, next) = parse_anthropic_page(&json!({"data":[{"id":"claude-a","display_name":"Claude A"}],"has_more":true,"last_id":"claude-a"}));
        assert_eq!((m[0].name.as_str(), m[0].tools, next.as_deref()), ("Claude A", Some(true), Some("claude-a")));
        let (_, next) = parse_anthropic_page(&json!({"data":[],"has_more":false,"last_id":"x"}));
        assert_eq!(next, None);
    }

    #[test]
    fn ollama_tags() {
        let m = parse_ollama_tags(&json!({"models":[{"name":"qwen2.5-coder:14b"},{"model":"llama3.2:3b"}]}));
        assert_eq!(m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["qwen2.5-coder:14b", "llama3.2:3b"]);
    }
}

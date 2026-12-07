use anyhow::{anyhow, Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Summary {
    /// A direct, confident summary of what this content is about. State facts plainly without hedging.
    pub summary: String,
    /// An array of 3-5 broad topic tags (lowercase, hyphenated if multi-word). Prefer general categories over narrow/specific terms.
    pub tags: Vec<String>,
}

pub trait LlmProvider {
    fn generate_summary(
        &self,
        title: &str,
        content: &str,
        custom_prompt: Option<&str>,
    ) -> Result<Summary>;
}

pub struct AnthropicProvider {
    api_key: String,
}

impl AnthropicProvider {
    pub fn new(api_key: String) -> Self {
        Self { api_key }
    }
}

#[derive(Serialize)]
struct AnthropicRequest {
    model: String,
    max_tokens: u32,
    messages: Vec<Message>,
    tools: Vec<Tool>,
    tool_choice: ToolChoice,
}

#[derive(Serialize)]
struct Tool {
    name: String,
    description: String,
    input_schema: serde_json::Value,
}

#[derive(Serialize)]
struct ToolChoice {
    #[serde(rename = "type")]
    type_: String,
    name: String,
}

#[derive(Serialize)]
struct Message {
    role: String,
    content: String,
}

#[derive(Deserialize, Debug)]
struct AnthropicResponse {
    content: Vec<ContentBlock>,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
enum ContentBlock {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
}

impl LlmProvider for AnthropicProvider {
    fn generate_summary(
        &self,
        title: &str,
        content: &str,
        custom_prompt: Option<&str>,
    ) -> Result<Summary> {
        let prompt = summary_prompt(title, content, custom_prompt);

        // Generate JSON schema from the Summary struct
        let schema = schemars::schema_for!(Summary);
        let schema_json = serde_json::to_value(schema).context("Failed to serialize schema")?;

        let client = reqwest::blocking::Client::new();
        let request_body = AnthropicRequest {
            model: "claude-sonnet-4-5-20250929".to_string(),
            max_tokens: 1024,
            messages: vec![Message {
                role: "user".to_string(),
                content: prompt,
            }],
            tools: vec![Tool {
                name: "generate_summary".to_string(),
                description: "Generate a summary and tags for a webpage".to_string(),
                input_schema: schema_json,
            }],
            tool_choice: ToolChoice {
                type_: "tool".to_string(),
                name: "generate_summary".to_string(),
            },
        };

        let response = client
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&request_body)
            .send()
            .context("Failed to send request to Anthropic API")?;

        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().unwrap_or_default();
            return Err(anyhow!("Anthropic API error ({}): {}", status, error_text));
        }

        let anthropic_response: AnthropicResponse = response
            .json()
            .context("Failed to parse Anthropic response")?;

        // Extract tool use from response
        for block in anthropic_response.content {
            if let ContentBlock::ToolUse { input, .. } = block {
                let summary: Summary = serde_json::from_value(input)
                    .context("Failed to parse summary from tool use")?;
                return Ok(summary);
            }
        }

        Err(anyhow!("No tool use found in Anthropic response"))
    }
}

fn summary_prompt(title: &str, content: &str, custom_prompt: Option<&str>) -> String {
    let truncated_content = truncate_content(content, 4000);
    let instruction = custom_prompt.unwrap_or("Summarize this content proportionally to its complexity. Simple or short content gets 1-2 sentences. Dense or technical content gets a longer summary that captures the key concepts, techniques, and terminology. Always include specific terms, names, and concepts someone would search for later. Focus on what makes this particular piece notable — not just what topic it covers, but what it contributes or argues.");
    format!(
        "Given this webpage, generate a summary and relevant tags.\n\nInstructions for summary: {}\n\nStyle: Write with confidence and directness. State what the content IS, not what it \"appears to be\" or \"seems to discuss\". Never start with \"This webpage\", \"This article\", \"This page\", \"This piece\", \"This appears\", \"A publication titled\", or any meta-reference to the format. Never use hedging language like \"appears to\", \"seems to\", \"likely\", or \"possibly\". Just describe the subject matter itself as if you were telling someone about it in conversation.\n\nTag guidelines: Generate 3-5 broad, general-purpose tags. Prefer wide categories (e.g., 'fiction', 'design', 'programming') over narrow or niche terms (e.g., avoid 'interactive-fiction', 'ios-app', 'mobile-reading'). Tags should be lowercase, using hyphens for multi-word tags (e.g., 'open-source' not 'opensource').\n\nTitle: {}\n\nContent: {}",
        instruction, title, truncated_content
    )
}

fn truncate_content(content: &str, max_bytes: usize) -> String {
    if content.len() <= max_bytes {
        content.to_string()
    } else {
        // Find the largest valid char boundary at or before max_bytes
        let mut end = max_bytes;
        while !content.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &content[..end])
    }
}

pub struct OpenAIProvider {
    api_key: String,
}

impl OpenAIProvider {
    pub fn new(api_key: String) -> Self {
        Self { api_key }
    }

    fn generate_summary_at(
        &self,
        client: &reqwest::blocking::Client,
        origin: &str,
        title: &str,
        content: &str,
        custom_prompt: Option<&str>,
    ) -> Result<Summary> {
        let mut schema = schemars::schema_for!(Summary).schema;
        schema.object().additional_properties =
            Some(Box::new(schemars::schema::Schema::Bool(false)));

        let request = serde_json::json!({
            "model": "gpt-6-luna",
            "input": summary_prompt(title, content, custom_prompt),
            "reasoning": {"effort": "none"},
            "store": false,
            "text": {
                "format": {
                    "type": "json_schema",
                    "name": "link_summary",
                    "strict": true,
                    "schema": schema,
                }
            },
        });

        let response = client
            .post(format!("{origin}/v1/responses"))
            .bearer_auth(&self.api_key)
            .json(&request)
            .send()
            .context("Failed to send request to OpenAI API")?;

        let status = response.status();
        if !status.is_success() {
            return Err(anyhow!("OpenAI API error ({status})"));
        }

        let response: OpenAIResponse =
            response.json().context("Failed to parse OpenAI response")?;
        response.into_summary()
    }
}

#[derive(Deserialize)]
struct OpenAIResponse {
    status: String,
    output: Vec<OpenAIOutput>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OpenAIOutput {
    Message {
        role: String,
        phase: Option<String>,
        content: Vec<OpenAIContent>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OpenAIContent {
    OutputText {
        text: String,
    },
    Refusal,
    #[serde(other)]
    Other,
}

// OpenAI's strict schema must not change what Anthropic's tool decoder accepts.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenAISummary {
    summary: String,
    tags: Vec<String>,
}

impl OpenAIResponse {
    fn into_summary(self) -> Result<Summary> {
        if self.status != "completed" {
            return Err(anyhow!(
                "OpenAI response was not completed ({})",
                self.status
            ));
        }

        let mut summary_text = None;
        for item in self.output {
            let OpenAIOutput::Message {
                role,
                phase,
                content,
            } = item
            else {
                continue;
            };
            if role != "assistant" {
                continue;
            }
            for part in content {
                match part {
                    OpenAIContent::Refusal => return Err(anyhow!("OpenAI refused to summarize")),
                    OpenAIContent::OutputText { text }
                        if matches!(phase.as_deref(), None | Some("final_answer")) =>
                    {
                        summary_text.get_or_insert(text);
                    }
                    _ => {}
                }
            }
        }

        let text = summary_text.context("OpenAI response did not contain a summary")?;
        let OpenAISummary { summary, tags } =
            serde_json::from_str(&text).context("Invalid summary in OpenAI response")?;
        Ok(Summary { summary, tags })
    }
}

impl LlmProvider for OpenAIProvider {
    fn generate_summary(
        &self,
        title: &str,
        content: &str,
        custom_prompt: Option<&str>,
    ) -> Result<Summary> {
        let client = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("Failed to build OpenAI HTTP client")?;
        self.generate_summary_at(
            &client,
            "https://api.openai.com",
            title,
            content,
            custom_prompt,
        )
    }
}

pub fn create_provider(
    anthropic_key: Option<String>,
    openai_key: Option<String>,
) -> Result<Box<dyn LlmProvider>> {
    if let Some(key) = anthropic_key {
        Ok(Box::new(AnthropicProvider::new(key)))
    } else if let Some(key) = openai_key {
        Ok(Box::new(OpenAIProvider::new(key)))
    } else {
        Err(anyhow!(
            "No LLM API key found. Set ANTHROPIC_API_KEY or OPENAI_API_KEY environment variable."
        ))
    }
}

#[cfg(test)]
mod openai_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_truncate_content_with_multibyte_chars() {
        // Create a string where byte 4000 falls inside a multi-byte character
        // Use "a" (1 byte) repeated 3998 times, then "'" (3 bytes: e2 80 99)
        let mut content = "a".repeat(3998);
        content.push('\u{2019}'); // Right single quotation mark - 3-byte UTF-8 character
        content.push_str("more content");

        // This should NOT panic - it should truncate at a valid char boundary
        let result = truncate_content(&content, 4000);

        // Should truncate before the multi-byte char
        assert_eq!(result.len(), 3998 + 3); // 3998 'a's + "..."
        assert!(result.ends_with("..."));
    }

    #[test]
    fn test_truncate_content_short_string() {
        let content = "short";
        let result = truncate_content(content, 100);
        assert_eq!(result, "short");
    }

    #[test]
    fn test_truncate_content_exact_boundary() {
        let content = "a".repeat(4000);
        let result = truncate_content(&content, 4000);
        assert_eq!(result, content);
    }
}

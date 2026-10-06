use indexmap::IndexMap;

/// Presentation is independent of which rules a field runs.
#[derive(Clone, Debug, Default)]
pub(super) struct Presentation {
    pub label: Option<String>,
    pub messages: IndexMap<String, String>,
}

/// A failure's identity and parameters, before choosing its wording.
#[derive(Clone, Debug)]
pub(crate) struct Message {
    rule: &'static str,
    parameters: Vec<(&'static str, String)>,
}

impl Message {
    pub(crate) fn new(rule: &'static str) -> Self {
        Self {
            rule,
            parameters: Vec::new(),
        }
    }

    pub(crate) fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.parameters.push((name, value.into()));
        self
    }

    pub(crate) fn default_message(&self, path: &str) -> String {
        self.render(path, &Presentation::default())
    }

    pub(super) fn render(&self, path: &str, presentation: &Presentation) -> String {
        let template = presentation
            .messages
            .get(self.rule)
            .map(String::as_str)
            .unwrap_or_else(|| default(self.rule));
        let attribute = presentation.label.clone().unwrap_or_else(|| path.replace('_', " "));
        let index = path.split('.').find_map(|part| part.parse::<usize>().ok());
        let mut parameters = self.parameters.clone();
        parameters.push(("attribute", attribute.clone()));
        parameters.push(("Attribute", {
            let mut chars = attribute.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().collect::<String>() + chars.as_str()
            })
        }));
        parameters.push(("ATTRIBUTE", attribute.to_uppercase()));
        if let Some(index) = index {
            parameters.push(("index", index.to_string()));
            parameters.push(("position", (index as u128 + 1).to_string()));
        }
        // Scan the template once. Labels and submitted values are literal text,
        // even when they contain something that looks like another placeholder.
        let mut output = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(start) = rest.find(':') {
            output.push_str(&rest[..start]);
            rest = &rest[start + 1..];
            let end = rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let name = &rest[..end];
            if let Some((_, value)) = parameters.iter().find(|(key, _)| *key == name) {
                output.push_str(value);
            } else {
                output.push(':');
                output.push_str(name);
            }
            rest = &rest[end..];
        }
        output.push_str(rest);
        output
    }
}

fn default(rule: &str) -> &'static str {
    match rule {
        "required" => "The :attribute field is required.",
        "string" => "The :attribute field must be a string.",
        "max_length" => "The :attribute field must not be greater than :max characters.",
        "min_items" => "The :attribute field must have at least :min items.",
        "max_items" => "The :attribute field must not have more than :max items.",
        "distinct" => "The :attribute field must contain distinct values.",
        "required_if" => "The :attribute field is required when :other is :value.",
        "required_with" => "The :attribute field is required when :values is present.",
        "prohibited_if" => "The :attribute field is prohibited when :other is :value.",
        "confirmed" => "The :attribute field confirmation does not match.",
        "array" => "The :attribute field must be an array.",
        "integer" => "The :attribute field must be an integer.",
        "between" => "The :attribute field must be between :min and :max.",
        "numeric" => "The :attribute field must be a number.",
        "finite" => "The :attribute field must be a finite number.",
        "boolean" => "The :attribute field must be true or false.",
        "character" => "The :attribute field must be a single character.",
        "prohibited" => "The :attribute field is prohibited.",
        "selected" => "The selected :attribute is invalid.",
        _ => "The :attribute field is invalid.",
    }
}

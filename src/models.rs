//! Data models: the business card schema.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A single phone number on the business card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PhoneItem {
    /// Number type: "mobile", "work", "fax", "home", etc. null if the card does not say.
    #[serde(rename = "type", default)]
    pub phone_type: Option<String>,
    /// The phone number as printed on the card (including the country code, if any).
    pub number: String,
}

/// Structured information extracted from the business card.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BusinessCard {
    /// The person's full name.
    #[serde(default)]
    pub full_name: Option<String>,
    /// Job title / position.
    #[serde(default)]
    pub job_title: Option<String>,
    /// Company / organization name.
    #[serde(default)]
    pub company: Option<String>,
    /// Phone numbers.
    #[serde(default)]
    pub phones: Vec<PhoneItem>,
    /// Email addresses.
    #[serde(default)]
    pub emails: Vec<String>,
    /// Website.
    #[serde(default)]
    pub website: Option<String>,
    /// Postal address (single line).
    #[serde(default)]
    pub address: Option<String>,
    /// Social media links / handles (LinkedIn, X, Instagram, etc.).
    #[serde(default)]
    pub social_links: Vec<String>,
    /// Notes about blurry, unreadable or suspicious fields and about conflicts between several images. ALWAYS written in English.
    #[serde(default)]
    pub raw_notes: Option<String>,
    /// Suggested tags: 3-6 short Title Case ENGLISH tags inferred ONLY from the card text: the company's sector (e.g. "Software", "Hospitality", "Construction"), main services/products printed on the card (e.g. "Cloud Services") and the city from the address in its usual English spelling (e.g. "Istanbul"). Translate Turkish words into English. No generic tags such as "Business Card", "Customer", "Company", "Firm", "Contact". [] if nothing can be inferred.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Useless generic tags (lowercase).
const GENERIC_TAGS: &[&str] = &[
    "kartvizit", "müşteri", "musteri", "şirket", "sirket", "firma", "iletişim", "iletisim", "business card", "company",
    "customer", "contact", "genel", "diğer", "diger", "firm", "card", "general", "other", "business",
];

impl BusinessCard {
    /// Cleans the model output: trims whitespace, turns empty strings into `null`,
    /// and drops empty/duplicate list items.
    pub fn normalize(mut self) -> Self {
        fn clean(v: Option<String>) -> Option<String> {
            v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
        }
        fn clean_link(v: Option<String>) -> Option<String> {
            clean(v.map(|s| plain_link(&s)))
        }
        fn clean_list(v: Vec<String>) -> Vec<String> {
            let mut out: Vec<String> = Vec::with_capacity(v.len());
            for s in v {
                let s = plain_link(&s);
                if !s.is_empty() && !out.iter().any(|e| e.eq_ignore_ascii_case(&s)) {
                    out.push(s);
                }
            }
            out
        }

        self.full_name = clean(self.full_name);
        self.job_title = clean(self.job_title);
        self.company = clean(self.company);
        self.website = clean_link(self.website);
        self.address = clean(self.address);
        self.raw_notes = clean(self.raw_notes);
        self.emails = clean_list(self.emails);
        self.social_links = clean_list(self.social_links);
        self.tags = clean_list(self.tags)
            .into_iter()
            .map(|t| t.trim_matches(|c: char| c == '#' || c == ',' || c == '.').trim().to_owned())
            .filter(|t| !t.is_empty() && t.chars().count() <= 50 && !GENERIC_TAGS.contains(&t.to_lowercase().as_str()))
            .take(6)
            .collect();

        let mut phones: Vec<PhoneItem> = Vec::with_capacity(self.phones.len());
        for p in self.phones {
            let number = p.number.trim().to_owned();
            if number.is_empty() || phones.iter().any(|e| e.number == number) {
                continue;
            }
            phones.push(PhoneItem {
                phone_type: clean(p.phone_type),
                number,
            });
        }
        self.phones = phones;
        self
    }
}

/// The model sometimes writes links as Markdown: "[www.x.com](https://www.x.com)" → "www.x.com",
/// "<https://x.com>" → "https://x.com", "[a@x.com](mailto:a@x.com)" → "a@x.com".
/// The text shown on the card (inside the square brackets) is preferred; if empty, the URL is used.
pub fn plain_link(s: &str) -> String {
    let t = s.trim();
    let mut out = t.to_owned();
    if let (Some(rest), true) = (t.strip_prefix('['), t.ends_with(')')) {
        if let Some((text, url)) = rest.split_once("](") {
            let url = url.trim_end_matches(')').trim();
            out = if text.trim().is_empty() { url.to_owned() } else { text.trim().to_owned() };
        }
    } else if t.starts_with('<') && t.ends_with('>') {
        out = t[1..t.len() - 1].trim().to_owned();
    }
    out.strip_prefix("mailto:").map(str::to_owned).unwrap_or(out).trim().to_owned()
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn markdown_links_become_plain_text() {
        assert_eq!(plain_link("[www.firmalogo.com](https://www.firmalogo.com)"), "www.firmalogo.com");
        assert_eq!(plain_link("<https://x.com>"), "https://x.com");
        assert_eq!(plain_link("[a@x.com](mailto:a@x.com)"), "a@x.com");
        assert_eq!(plain_link("[](https://x.com/in/ali)"), "https://x.com/in/ali");
        assert_eq!(plain_link(" www.x.com "), "www.x.com");

        let card = BusinessCard {
            website: Some("[www.firmalogo.com](https://www.firmalogo.com)".into()),
            emails: vec!["[info@x.com](mailto:info@x.com)".into()],
            social_links: vec!["[linkedin.com/in/ali](https://linkedin.com/in/ali)".into()],
            ..Default::default()
        }
        .normalize();
        assert_eq!(card.website.as_deref(), Some("www.firmalogo.com"));
        assert_eq!(card.emails, vec!["info@x.com".to_owned()]);
        assert_eq!(card.social_links, vec!["linkedin.com/in/ali".to_owned()]);
    }

    #[test]
    fn generic_tags_dropped_max_6() {
        let card = BusinessCard {
            tags: ["Software", "software", "Business Card", "#Istanbul", "Company", "A", "B", "C", "D", "E"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            ..Default::default()
        }
        .normalize();
        assert_eq!(card.tags, vec!["Software", "Istanbul", "A", "B", "C", "D"]);
    }
}

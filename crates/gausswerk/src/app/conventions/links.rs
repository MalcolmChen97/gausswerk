//! That the docs' links lead somewhere.

use std::path::Path;

use super::sources::*;

/// The anchor GitHub gives a heading: lowercase, without punctuation, a
/// hyphen for each space.
fn anchor(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// A page's lines outside its code blocks.
fn prose(page: &str) -> Vec<&str> {
    let mut fenced = false;
    page.lines()
        .filter(|line| {
            let fence = line.trim_start().starts_with("```");
            fenced ^= fence;
            !fenced && !fence
        })
        .collect()
}

/// The links in a page's text, as written: `file#heading`.
fn links(page: &str) -> impl Iterator<Item = &str> {
    prose(page)
        .into_iter()
        .flat_map(|line| line.split("](").skip(1))
        .filter_map(|rest| rest.split_once(')'))
        .map(|(link, _)| link)
}

/// Whether `link`, on `page`, leads to a file that's there and, if it
/// names one, a heading in it.
fn leads_somewhere(page: &Path, link: &str) -> bool {
    let (file, heading) = link.split_once('#').unwrap_or((link, ""));
    let target = if file.is_empty() {
        page.to_path_buf()
    } else {
        page.parent().unwrap().join(file)
    };
    if heading.is_empty() {
        return target.exists();
    }
    let Ok(text) = std::fs::read_to_string(&target) else {
        return false;
    };
    prose(&text)
        .iter()
        .filter(|line| line.starts_with('#'))
        .any(|line| anchor(line.trim_start_matches('#')) == heading)
}

/// Every relative link in the README and the docs leads to a file, and its
/// `#anchor` to a heading there: a page renamed or a section moved leaves
/// readers of the others at a dead end.
#[test]
fn the_docs_links_lead_somewhere() {
    let root = root();
    let mut pages = files_with(&root.join("docs"), &["md"]);
    pages.extend(["README.md", "CONTRIBUTING.md", "SECURITY.md"].map(|name| root.join(name)));
    let mut broken = Vec::new();
    for page in &pages {
        let text = std::fs::read_to_string(page).unwrap();
        for link in links(&text).filter(|link| !link.contains("://")) {
            if !leads_somewhere(page, link) {
                let page = page.strip_prefix(&root).unwrap().display();
                broken.push(format!("{page}: {link}"));
            }
        }
    }
    assert!(broken.is_empty(), "links that lead nowhere: {broken:#?}");
}

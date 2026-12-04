//! A small INI reader and writer for `atlas.ini`: `[section]` and `[section:qualifier]` headers, `key = value`
//! lines, repeated keys kept in order (they are lists), `;` and `#` comments, blank lines. No interpolation, no
//! escaping: values are taken as written (surrounding whitespace trimmed). Malformed lines are skipped, never fatal.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ini {
    /// Sections in file order; keys in line order, repeats preserved.
    sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    pub fn parse(text: &str) -> Ini {
        let mut ini = Ini::default();
        let mut current: Option<usize> = None;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                let name = name.trim();
                if name.is_empty() {
                    continue;
                }
                let index = match ini.sections.iter().position(|(s, _)| s == name) {
                    Some(i) => i,
                    None => {
                        ini.sections.push((name.to_string(), Vec::new()));
                        ini.sections.len() - 1
                    }
                };
                current = Some(index);
                continue;
            }
            let Some((key, value)) = line.split_once('=') else { continue };
            let (key, value) = (key.trim(), value.trim());
            if key.is_empty() {
                continue;
            }
            let Some(index) = current else { continue };
            ini.sections[index].1.push((key.to_string(), value.to_string()));
        }
        ini
    }

    fn section_index(&self, section: &str) -> Option<usize> {
        self.sections.iter().position(|(s, _)| s == section)
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.section_index(section)
            .and_then(|i| self.sections[i].1.iter().rev().find(|(k, _)| k == key))
            .map(|(_, v)| v.as_str())
    }

    pub fn get_all(&self, section: &str, key: &str) -> Vec<&str> {
        self.section_index(section)
            .map(|i| self.sections[i].1.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str()).collect())
            .unwrap_or_default()
    }

    /// Replaces (or adds) a key: the first occurrence keeps its place, later duplicates are dropped.
    pub fn set(&mut self, section: &str, key: &str, value: String) {
        let index = match self.section_index(section) {
            Some(i) => i,
            None => {
                self.sections.push((section.to_string(), Vec::new()));
                self.sections.len() - 1
            }
        };
        let entries = &mut self.sections[index].1;
        match entries.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => {
                *v = value;
                let mut seen = false;
                entries.retain(|(k, _)| {
                    if k != key {
                        return true;
                    }
                    if seen {
                        return false;
                    }
                    seen = true;
                    true
                });
            }
            None => entries.push((key.to_string(), value)),
        }
    }

    /// Adds another value for a key: the way lists (recent folders, favourites) are written.
    pub fn append(&mut self, section: &str, key: &str, value: String) {
        let index = match self.section_index(section) {
            Some(i) => i,
            None => {
                self.sections.push((section.to_string(), Vec::new()));
                self.sections.len() - 1
            }
        };
        self.sections[index].1.push((key.to_string(), value));
    }

    pub fn remove_section(&mut self, section: &str) {
        self.sections.retain(|(s, _)| s != section);
    }

    /// Every key and value of one section, in file order.
    pub fn entries(&self, section: &str) -> &[(String, String)] {
        self.section_index(section).map(|i| self.sections[i].1.as_slice()).unwrap_or(&[])
    }

    /// Names of the sections starting with `prefix` (for `search:`-style qualifiers), in file order.
    pub fn sections_with_prefix(&self, prefix: &str) -> Vec<&str> {
        self.sections.iter().filter(|(s, _)| s.starts_with(prefix)).map(|(s, _)| s.as_str()).collect()
    }

    /// Canonical text: sections in insert order, one key per line, a blank line between sections.
    #[allow(clippy::inherent_to_string)]
    pub fn to_string(&self) -> String {
        let mut out = String::new();
        for (i, (section, entries)) in self.sections.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push('[');
            out.push_str(section);
            out.push_str("]\n");
            for (key, value) in entries {
                out.push_str(key);
                out.push_str(" = ");
                out.push_str(value);
                out.push('\n');
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_round_trips_through_the_writer() {
        let text = "[general]\ntheme = dark\naccent = 90,170,255\n\n[layout]\ntab_strip = bottom\ndetails_width = 460\n";
        let ini = Ini::parse(text);
        assert_eq!(ini.get("general", "theme"), Some("dark"));
        assert_eq!(ini.get("layout", "details_width"), Some("460"));
        let again = Ini::parse(&ini.to_string());
        assert_eq!(again, ini);
    }

    #[test]
    fn repeated_keys_are_lists_and_get_reads_the_last() {
        let ini = Ini::parse("[recent]\npath = D:/a\npath = D:/b\npath = D:/c\n");
        assert_eq!(ini.get_all("recent", "path"), vec!["D:/a", "D:/b", "D:/c"]);
        assert_eq!(ini.get("recent", "path"), Some("D:/c"));
        let mut ini = ini;
        ini.append("recent", "path", "D:/d".into());
        assert_eq!(ini.get_all("recent", "path").len(), 4);
    }

    #[test]
    fn comments_blank_lines_and_malformed_lines_are_skipped() {
        let ini = Ini::parse("; a comment\n# another\n\n[general]\ntheme = light\nthis line has no equals\n= orphan value\n[unclosed\n[general]\naccent = 1,2,3\n");
        assert_eq!(ini.get("general", "theme"), Some("light"));
        assert_eq!(ini.get("general", "accent"), Some("1,2,3"));
        assert_eq!(ini.sections_with_prefix(""), vec!["general"]);
        assert_eq!(Ini::parse("").sections_with_prefix("x"), Vec::<&str>::new());
    }

    #[test]
    fn qualified_sections_are_discovered_by_prefix() {
        let ini = Ini::parse("[search:icons]\ntext = icon\nformat = 13\n\n[search:normals]\ntext = _n\n");
        assert_eq!(ini.sections_with_prefix("search:"), vec!["search:icons", "search:normals"]);
        assert_eq!(ini.get("search:normals", "text"), Some("_n"));
        assert!(ini.get("search:icons", "map").is_none());
    }

    #[test]
    fn set_replaces_in_place_and_remove_drops_the_section() {
        let mut ini = Ini::parse("[a]\nx = 1\ny = 2\nx = 3\n[b]\nz = 4\n");
        ini.set("a", "x", "9".into());
        assert_eq!(ini.get_all("a", "x"), vec!["9"]);
        assert_eq!(ini.to_string(), "[a]\nx = 9\ny = 2\n\n[b]\nz = 4\n");
        ini.set("c", "new", "v".into());
        assert_eq!(ini.get("c", "new"), Some("v"));
        ini.remove_section("a");
        assert!(ini.get("a", "x").is_none());
    }
}

//! Plain-text rendering for help pages, including the common SMCL paragraph,
//! column, option-table, and inline directives.
use super::catalog::HelpCatalog;
use unicode_width::UnicodeWidthStr;

const WIDTH: usize = 79;

pub(super) fn render(source: &str, catalog: &HelpCatalog) -> String {
    let mut renderer = Renderer {
        catalog,
        text: String::new(),
        paragraph: None,
        option_column: 23,
        columns: (0, 22),
    };
    for line in source.lines() {
        renderer.line(line);
    }
    renderer.flush_paragraph();
    let text = renderer.text.trim_end();
    if text.is_empty() {
        String::new()
    } else {
        format!("{}\n", text.trim_start_matches('\n'))
    }
}

struct Directive<'a> {
    tag: &'a str,
    args: &'a str,
    value: Option<&'a str>,
}

impl<'a> Directive<'a> {
    fn parse(raw: &'a str) -> Self {
        let raw = raw.trim_start();
        let tag_end = raw
            .find(|c: char| c == ':' || c.is_whitespace())
            .unwrap_or(raw.len());
        let tag = &raw[..tag_end];
        let rest = raw[tag_end..].trim_start();
        let mut depth = 0;
        let mut quoted = false;
        let colon = rest.char_indices().find_map(|(index, ch)| {
            match ch {
                '"' if depth == 0 => quoted = !quoted,
                '{' if !quoted => depth += 1,
                '}' if !quoted => depth -= 1,
                ':' if !quoted && depth == 0 => return Some(index),
                _ => {}
            }
            None
        });
        let (args, value) = colon.map_or((rest, None), |i| (&rest[..i], Some(&rest[i + 1..])));
        Self {
            tag,
            args: args.trim(),
            value,
        }
    }
}

enum Part<'a> {
    Text(&'a str),
    Directive(Directive<'a>),
}

fn parts(mut rest: &str) -> impl Iterator<Item = Part<'_>> {
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        match rest.find('{') {
            Some(0) => {
                let mut depth = 0;
                for (index, ch) in rest.char_indices() {
                    if ch == '{' {
                        depth += 1;
                    } else if ch == '}' {
                        depth -= 1;
                        if depth == 0 {
                            let directive = Directive::parse(&rest[1..index]);
                            rest = &rest[index + 1..];
                            return Some(Part::Directive(directive));
                        }
                    }
                }
                Some(Part::Text(std::mem::take(&mut rest)))
            }
            Some(index) => {
                let (text, tail) = rest.split_at(index);
                rest = tail;
                Some(Part::Text(text))
            }
            None => Some(Part::Text(std::mem::take(&mut rest))),
        }
    })
}

struct Paragraph {
    lead: String,
    text: String,
    indent: usize,
    next_indent: usize,
    right: usize,
}

impl Paragraph {
    fn new(indent: usize, next_indent: usize, right: usize) -> Self {
        Self {
            lead: String::new(),
            text: String::new(),
            indent,
            next_indent,
            right,
        }
    }

    fn wrap(self, output: &mut String) {
        let width = WIDTH - self.right.min(WIDTH / 2);
        let indent = self.indent.min(WIDTH / 2);
        let mut column = indent;
        if self.text.trim().is_empty() && self.lead.is_empty() {
            return;
        }
        output.push_str(&" ".repeat(indent));
        output.push_str(&self.lead);
        column += self.lead.width();
        let mut first_word = true;
        for word in self.text.split_whitespace() {
            let word_width = word.width();
            let space = usize::from(!first_word);
            if (!first_word || !self.lead.is_empty()) && column + space + word_width > width {
                output.truncate(output.trim_end_matches(' ').len());
                output.push('\n');
                column = self.next_indent.min(WIDTH / 2);
                output.push_str(&" ".repeat(column));
            } else if space == 1 {
                output.push(' ');
                column += 1;
            }
            output.push_str(word);
            column += word_width;
            first_word = false;
        }
        output.truncate(output.trim_end_matches(' ').len());
        output.push('\n');
    }
}

struct Renderer<'a> {
    catalog: &'a HelpCatalog,
    text: String,
    paragraph: Option<Paragraph>,
    option_column: usize,
    columns: (usize, usize),
}

impl Renderer<'_> {
    fn line(&mut self, line: &str) {
        if line.trim().is_empty() {
            self.flush_paragraph();
            self.blank();
            return;
        }

        let mut buffer = String::new();
        for part in parts(line) {
            match part {
                Part::Text(text) => buffer.push_str(text),
                Part::Directive(directive) => {
                    if is_block(directive.tag) {
                        self.fragment(&buffer);
                        buffer.clear();
                        self.block(&directive);
                    } else {
                        buffer.push_str(&inline_directive(&directive, self.catalog, 0));
                    }
                }
            }
        }
        self.fragment(&buffer);
    }

    fn fragment(&mut self, fragment: &str) {
        if fragment.trim().is_empty() {
            return;
        }
        if let Some(paragraph) = &mut self.paragraph {
            if !paragraph.text.is_empty() {
                paragraph.text.push(' ');
            }
            paragraph.text.push_str(fragment.trim());
        } else {
            self.text.push_str(fragment.trim_end());
            self.text.push('\n');
        }
    }

    fn block(&mut self, d: &Directive<'_>) {
        self.flush_paragraph();
        let values: Vec<_> = d.args.split_whitespace().collect();
        let number = |i: usize, default: usize| {
            values
                .get(i)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(default)
                .min(76)
        };
        let value = d.value.unwrap_or_default();
        let indentation = match d.tag {
            "p" | "pin" | "psee" => Some((0, 0, 0)),
            "pstd" => Some((4, 4, 2)),
            "phang" => Some((4, 8, 2)),
            "phang2" => Some((8, 12, 2)),
            "phang3" => Some((12, 16, 2)),
            "pmore" | "pin2" => Some((8, 8, 2)),
            "pmore2" | "pin3" => Some((12, 12, 2)),
            "pmore3" => Some((16, 16, 2)),
            _ => None,
        };
        if let Some((first, next, right)) = indentation {
            self.paragraph = Some(Paragraph::new(
                number(0, first),
                number(1, next),
                number(2, right),
            ));
            self.fragment(&inline(value, self.catalog, 0));
            return;
        }

        match d.tag {
            "title" | "dlgtab" | "syntab" => {
                self.blank();
                self.fragment(&inline(value, self.catalog, 0));
                self.blank();
            }
            "p2colset" => {
                self.columns = (
                    number(0, 1).saturating_sub(1),
                    number(2, 23).saturating_sub(1),
                )
            }
            "p2colreset" => self.columns = (0, 22),
            "synoptset" => self.option_column = number(0, 19) + 4,
            "synopt" | "synopthdr" => {
                let label = if d.tag == "synopthdr" && value.is_empty() {
                    "Options"
                } else {
                    value
                };
                self.column(4, self.option_column, label);
            }
            "p2col" | "p2coldent" => {
                let columns = if values.is_empty() {
                    self.columns
                } else {
                    (
                        number(0, 1).saturating_sub(1),
                        number(2, 23).saturating_sub(1),
                    )
                };
                self.column(columns.0, columns.1, value);
            }
            "synoptline" | "p2line" => self.fragment(&"-".repeat(WIDTH)),
            "break" => self.blank(),
            "center" | "right" => {
                let text = inline(value, self.catalog, 0);
                let free = WIDTH.saturating_sub(text.width());
                let indent = if d.tag == "center" { free / 2 } else { free };
                self.fragment(&format!("{}{text}", " ".repeat(indent)));
            }
            _ => {}
        }
    }

    fn column(&mut self, left: usize, right: usize, value: &str) {
        let right = right.max(left + 2).min(WIDTH / 2);
        let label = inline(value, self.catalog, 0);
        let mut paragraph = Paragraph::new(left, right, 1);
        if left + label.width() + 2 > right {
            self.fragment(&format!("{}{label}", " ".repeat(left)));
            paragraph.indent = right;
        } else {
            paragraph.lead = format!("{label}{}", " ".repeat(right - left - label.width()));
        }
        self.paragraph = Some(paragraph);
    }

    fn flush_paragraph(&mut self) {
        if let Some(paragraph) = self.paragraph.take() {
            paragraph.wrap(&mut self.text);
        }
    }

    fn blank(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with("\n\n") {
            self.text.push('\n');
        }
    }
}

fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "p_end"
            | "pstd"
            | "phang"
            | "phang2"
            | "phang3"
            | "pmore"
            | "pmore2"
            | "pmore3"
            | "pin"
            | "pin2"
            | "pin3"
            | "psee"
            | "title"
            | "dlgtab"
            | "syntab"
            | "p2colset"
            | "p2col"
            | "p2coldent"
            | "p2colreset"
            | "p2line"
            | "synoptset"
            | "synopthdr"
            | "synopt"
            | "synoptline"
            | "break"
            | "center"
            | "right"
    )
}

fn inline(source: &str, catalog: &HelpCatalog, depth: usize) -> String {
    if depth > 32 {
        return String::new();
    }
    parts(source)
        .map(|part| match part {
            Part::Text(text) => text.to_owned(),
            Part::Directive(directive) => inline_directive(&directive, catalog, depth + 1),
        })
        .collect()
}

fn inline_directive(d: &Directive<'_>, catalog: &HelpCatalog, depth: usize) -> String {
    let content = || inline(d.value.unwrap_or_default(), catalog, depth + 1);
    match d.tag {
        "smcl" | "..." | "*" | "marker" | "viewerjumpto" | "vieweralsosee" | "viewerdialog"
        | "reset" => String::new(),
        "findalias" => catalog
            .text_alias(d.args)
            .map_or_else(String::new, |alias| inline(&alias, catalog, depth + 1)),
        "space" | "hline" => {
            let n = d
                .args
                .parse::<usize>()
                .unwrap_or(if d.tag == "space" { 1 } else { WIDTH })
                .min(WIDTH);
            (if d.tag == "space" { " " } else { "-" }).repeat(n)
        }
        "c" => match d.args {
            "-(" | "lbrace" => "{".into(),
            ")-" | "rbrace" => "}".into(),
            "lt" => "<".into(),
            "gt" => ">".into(),
            "|" | "bar" => "|".into(),
            _ => d.args.to_owned(),
        },
        "col" | "tab" => " ".repeat(4),
        "dup" => {
            let text = content();
            let count = d.args.parse::<usize>().unwrap_or(1).min(WIDTH);
            text.repeat(count.min(4096 / text.len().max(1)))
        }
        "cmdab" => content().replace(':', ""),
        "opt" | "opth" => render_option(d, catalog, depth),
        "help" | "helpb" | "view" | "browse" | "stata" | "search" | "dialog" => {
            if d.value.is_some() {
                content()
            } else {
                help_label(d.args).to_owned()
            }
        }
        "manhelp" | "manhelpi" => {
            let (topic, manual) = d
                .args
                .split_once(char::is_whitespace)
                .unwrap_or((d.args, ""));
            let topic = if d.value.is_some() {
                content()
            } else {
                topic.replace('_', " ")
            };
            if manual.trim().is_empty() {
                topic
            } else {
                format!("[{}] {topic}", manual.trim())
            }
        }
        "manlink" | "mansection" => {
            if d.value.is_some() {
                content()
            } else if let Some((manual, topic)) = d.args.split_once(char::is_whitespace) {
                format!("[{manual}] {}", topic.trim().replace('_', " "))
            } else {
                d.args.to_owned()
            }
        }
        "ifin" => "[if] [in]".into(),
        "ch_endash" => "–".into(),
        "txt" | "res" | "cmd" | "com" | "it" | "bf" | "hi" | "ul" | "err" | "inp" | "text"
        | "result" | "bind" | "rm" | "red" => content(),
        _ if d.value.is_some() => content(),
        _ if !d.args.is_empty() => inline(d.args, catalog, depth + 1),
        _ => d.tag.to_owned(),
    }
}

fn help_label(args: &str) -> &str {
    let label = args.trim_matches('"');
    label.split_once("##").map_or(label, |(topic, anchor)| {
        if topic.is_empty() {
            anchor.split('|').next().unwrap_or(anchor)
        } else {
            topic
        }
    })
}

fn render_option(d: &Directive<'_>, catalog: &HelpCatalog, depth: usize) -> String {
    let raw = match d.value {
        Some(value) if d.args.is_empty() => value.to_owned(),
        Some(value) => format!("{}{value}", d.args),
        None => d.args.to_owned(),
    };
    let option = inline(&raw, catalog, depth + 1);
    if let Some((name, args)) = option.split_once('(')
        && let Some(args) = args.strip_suffix(')')
    {
        let label = args.rsplit_once(':').map_or(args, |(_, label)| label);
        format!("{}({label})", name.replace(':', ""))
    } else {
        option.replace(':', "")
    }
}

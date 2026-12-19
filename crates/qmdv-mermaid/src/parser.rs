//! Hand-written Mermaid parsers.
//!
//! Every parser is total: malformed lines are skipped where the meaning is
//! recoverable, and structurally unusable input returns a [`MermaidError`] so
//! the renderer can fall back to a highlighted code block. No parser panics.

use std::collections::HashMap;

use crate::MermaidError;
use crate::ast::*;

/// A parsed diagram plus its source (the source is kept by the caller; this is
/// only used by tests and the public convenience wrapper).
pub fn parse(source: &str) -> Result<Diagram, MermaidError> {
    let mut lines: Vec<&str> = Vec::new();
    for line in source.lines() {
        let line = strip_comment(line).trim();
        if line.is_empty() {
            continue;
        }
        lines.push(line);
    }
    let Some(first) = lines.first().copied() else {
        return Err(MermaidError::new("空の Mermaid ブロックです"));
    };
    let keyword = first
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match keyword.as_str() {
        "graph" | "flowchart" => parse_flowchart(&lines),
        "sequencediagram" => parse_sequence(&lines),
        "statediagram" | "statediagram-v2" => parse_state(&lines),
        "pie" => parse_pie(&lines),
        "classdiagram" => parse_class(&lines),
        "erdiagram" => parse_er(&lines),
        "gantt" => parse_gantt(&lines),
        other => Err(MermaidError::new(format!("未知の図種別です: {other}"))),
    }
}

/// Drop `%%` comments (outside nothing special: Mermaid comments are line
/// based, so the rest of the line is dropped).
fn strip_comment(line: &str) -> &str {
    match line.find("%%") {
        Some(index) => &line[..index],
        None => line,
    }
}

/// Split the remainder of a directive such as `participant A as Alice`.
fn keyword_rest<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let head = line.get(..keyword.len())?;
    if !head.eq_ignore_ascii_case(keyword) {
        return None;
    }
    let rest = &line[keyword.len()..];
    // Require a word boundary so `stateDiagram` is not read as `state`.
    if rest.is_empty() {
        return Some(rest);
    }
    let first = rest.chars().next()?;
    (first.is_whitespace() || first == '"').then_some(rest.trim())
}

fn skip_spaces(s: &str, pos: &mut usize) {
    while let Some(ch) = s.get(*pos..).and_then(|rest| rest.chars().next()) {
        if ch.is_whitespace() {
            *pos += ch.len_utf8();
        } else {
            break;
        }
    }
}

fn clean_label(raw: &str) -> String {
    let raw = raw.trim();
    let raw = raw
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(raw);
    raw.replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
        .trim()
        .to_owned()
}

// ---------------------------------------------------------------------------
// flowchart / graph
// ---------------------------------------------------------------------------

#[derive(Default)]
struct GraphBuilder {
    nodes: Vec<FlowNode>,
    ids: HashMap<String, usize>,
    edges: Vec<FlowEdge>,
    subgraphs: Vec<Subgraph>,
    group_stack: Vec<usize>,
}

impl GraphBuilder {
    fn node(&mut self, id: &str, shape: Option<NodeShape>, label: Option<String>) -> usize {
        if let Some(index) = self.ids.get(id).copied() {
            let node = &mut self.nodes[index];
            if let Some(shape) = shape {
                node.shape = shape;
            }
            if let Some(label) = label.filter(|label| !label.is_empty()) {
                node.label = label;
            }
            if node.group.is_none() {
                node.group = self.group_stack.last().copied();
            }
            return index;
        }
        let index = self.nodes.len();
        let shape = shape.unwrap_or(NodeShape::Rect);
        let label = label.unwrap_or_else(|| id.to_owned());
        let group = self.group_stack.last().copied();
        self.nodes.push(FlowNode {
            id: id.to_owned(),
            label,
            shape,
            group,
        });
        self.ids.insert(id.to_owned(), index);
        index
    }
}

fn parse_node_ref(s: &str, pos: &mut usize) -> Option<(String, Option<NodeShape>, Option<String>)> {
    skip_spaces(s, pos);
    let start = *pos;
    while let Some(ch) = s.get(*pos..).and_then(|rest| rest.chars().next()) {
        if ch.is_alphanumeric() || ch == '_' || ch == '.' {
            *pos += ch.len_utf8();
        } else {
            break;
        }
    }
    if *pos == start {
        return None;
    }
    let id = s[start..*pos].to_owned();
    skip_spaces(s, pos);
    let rest = &s[*pos..];
    let (shape, label) = if let Some(inner) = rest.strip_prefix("((") {
        let end = inner.find("))")?;
        *pos += 2 + end + 2;
        (Some(NodeShape::Circle), Some(clean_label(&inner[..end])))
    } else if let Some(inner) = rest.strip_prefix('(') {
        let end = inner.find(')')?;
        *pos += 1 + end + 1;
        (Some(NodeShape::Round), Some(clean_label(&inner[..end])))
    } else if let Some(inner) = rest.strip_prefix('{') {
        let end = inner.find('}')?;
        *pos += 1 + end + 1;
        (Some(NodeShape::Diamond), Some(clean_label(&inner[..end])))
    } else if let Some(inner) = rest.strip_prefix('[') {
        let end = inner.find(']')?;
        *pos += 1 + end + 1;
        (Some(NodeShape::Rect), Some(clean_label(&inner[..end])))
    } else {
        (None, None)
    };
    skip_spaces(s, pos);
    Some((id, shape, label))
}

fn parse_edge_token(s: &str, pos: &mut usize) -> Option<EdgeStyle> {
    let start = *pos;
    let mut has_mark = false;
    let mut thick = false;
    let mut dotted = false;
    while let Some(ch) = s.get(*pos..).and_then(|rest| rest.chars().next()) {
        match ch {
            '-' => {
                has_mark = true;
                *pos += 1;
            }
            '=' => {
                has_mark = true;
                thick = true;
                *pos += 1;
            }
            '.' => {
                dotted = true;
                *pos += 1;
            }
            _ => break,
        }
    }
    if !has_mark {
        *pos = start;
        return None;
    }
    let arrow = s.get(*pos..).is_some_and(|rest| rest.starts_with('>'));
    if arrow {
        *pos += 1;
    }
    Some(EdgeStyle {
        arrow,
        dotted,
        thick,
    })
}

fn parse_edge_label(s: &str, pos: &mut usize) -> Option<String> {
    skip_spaces(s, pos);
    let rest = s.get(*pos..)?;
    let inner = rest.strip_prefix('|')?;
    let end = inner.find('|')?;
    *pos += 1 + end + 1;
    Some(clean_label(&inner[..end]))
}

fn parse_flowchart(lines: &[&str]) -> Result<Diagram, MermaidError> {
    let header = lines[0];
    let direction = header
        .split_whitespace()
        .nth(1)
        .and_then(Direction::parse)
        .unwrap_or_default();
    let mut builder = GraphBuilder::default();

    for line in &lines[1..] {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = keyword_rest(line, "subgraph") {
            let title = if let Some(start) = rest.find('[') {
                rest[start + 1..].trim_end_matches(']').trim()
            } else {
                rest
            };
            builder.subgraphs.push(Subgraph {
                title: clean_label(title),
            });
            builder.group_stack.push(builder.subgraphs.len() - 1);
            continue;
        }
        if lower == "end" {
            builder.group_stack.pop();
            continue;
        }
        if lower.starts_with("direction ") {
            continue;
        }
        if lower == "classdef default" {
            continue;
        }
        if let Some((id, shape, label)) = parse_node_ref(line, &mut 0usize) {
            let mut current = builder.node(&id, shape, label);
            let mut pos = 0usize;
            // Re-scan for the position after the first node ref.
            if parse_node_ref(line, &mut pos).is_none() {
                continue;
            }
            loop {
                skip_spaces(line, &mut pos);
                let Some(style) = parse_edge_token(line, &mut pos) else {
                    break;
                };
                let edge_label = parse_edge_label(line, &mut pos);
                let Some((next_id, shape, label)) = parse_node_ref(line, &mut pos) else {
                    break;
                };
                let next = builder.node(&next_id, shape, label);
                builder.edges.push(FlowEdge {
                    from: current,
                    to: next,
                    label: edge_label,
                    style,
                });
                current = next;
            }
        }
    }
    // `builder.group_stack` is only used for new nodes; clear it so later
    // nodes are not attached to a group that is already closed.
    builder.group_stack.clear();
    Ok(Diagram::Flowchart(Flowchart {
        direction,
        nodes: builder.nodes,
        edges: builder.edges,
        subgraphs: builder.subgraphs,
    }))
}

// ---------------------------------------------------------------------------
// sequenceDiagram
// ---------------------------------------------------------------------------

fn parse_sequence(lines: &[&str]) -> Result<Diagram, MermaidError> {
    let mut participants: Vec<Participant> = Vec::new();
    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut events = Vec::new();

    fn participant(
        participants: &mut Vec<Participant>,
        ids: &mut HashMap<String, usize>,
        raw: &str,
        label: Option<&str>,
    ) -> usize {
        let id = raw.trim().trim_end_matches(['+', '-']);
        if let Some(index) = ids.get(id).copied() {
            if let Some(label) = label {
                participants[index].label = label.to_owned();
            }
            return index;
        }
        let index = participants.len();
        participants.push(Participant {
            id: id.to_owned(),
            label: label.unwrap_or(id).to_owned(),
        });
        ids.insert(id.to_owned(), index);
        index
    }

    for line in &lines[1..] {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) =
            keyword_rest(line, "participant").or_else(|| keyword_rest(line, "actor"))
        {
            let (id, label) = match rest.split_once(" as ") {
                Some((id, label)) => (id.trim(), Some(label.trim())),
                None => (rest.trim(), None),
            };
            participant(&mut participants, &mut ids, id, label);
            continue;
        }
        if lower.starts_with("note ") {
            if let Some(note) = parse_note(line, &mut participants, &mut ids) {
                events.push(SeqEvent::Note(note));
            }
            continue;
        }
        let keyword = line
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if let Some(kind) = GroupKind::parse(&keyword) {
            let label = line[keyword.len()..].trim().to_owned();
            events.push(SeqEvent::GroupStart { kind, label });
            continue;
        }
        if keyword == "else" || keyword == "and" {
            let label = line[keyword.len()..].trim().to_owned();
            events.push(SeqEvent::GroupElse { label });
            continue;
        }
        if keyword == "end" {
            events.push(SeqEvent::GroupEnd);
            continue;
        }
        if [
            "autonumber",
            "title",
            "activate",
            "deactivate",
            "box",
            "link",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        {
            continue;
        }
        if let Some(message) = parse_message(line, &mut participants, &mut ids) {
            events.push(SeqEvent::Message(message));
        }
    }

    Ok(Diagram::Sequence(SequenceDiagram {
        participants,
        events,
    }))
}

fn arrow_style(token: &str) -> MessageStyle {
    match token {
        "->>" => MessageStyle::SolidArrow,
        "-->>" => MessageStyle::DottedArrow,
        "-->" => MessageStyle::DottedLine,
        _ => MessageStyle::SolidLine,
    }
}

fn parse_message(
    line: &str,
    participants: &mut Vec<Participant>,
    ids: &mut HashMap<String, usize>,
) -> Option<Message> {
    // Longest tokens first so `->>` is not read as `->`.
    let token = ["-->>", "->>", "-->", "->", "--x", "-x", "--)", "-)"]
        .iter()
        .find(|token| line.contains(**token))
        .copied()?;
    let (left, right) = line.split_once(token)?;
    let from_id = left.trim();
    if from_id.is_empty() {
        return None;
    }
    let (to_part, text) = match right.split_once(':') {
        Some((to, text)) => (to.trim(), text.trim().to_owned()),
        None => (right.trim(), String::new()),
    };
    let to_id = to_part.trim().trim_end_matches(['+', '-']).trim();
    if to_id.is_empty() {
        return None;
    }
    let from = ensure_participant(participants, ids, from_id);
    let to = ensure_participant(participants, ids, to_id);
    Some(Message {
        from,
        to,
        text,
        style: arrow_style(token),
    })
}

fn ensure_participant(
    participants: &mut Vec<Participant>,
    ids: &mut HashMap<String, usize>,
    id: &str,
) -> usize {
    if let Some(index) = ids.get(id).copied() {
        return index;
    }
    let index = participants.len();
    participants.push(Participant {
        id: id.to_owned(),
        label: id.to_owned(),
    });
    ids.insert(id.to_owned(), index);
    index
}

fn parse_note(
    line: &str,
    participants: &mut Vec<Participant>,
    ids: &mut HashMap<String, usize>,
) -> Option<Note> {
    let lower = line.to_ascii_lowercase();
    let (position, rest_start) = if lower.starts_with("note right of ") {
        (NotePosition::Right, "note right of ".len())
    } else if lower.starts_with("note left of ") {
        (NotePosition::Left, "note left of ".len())
    } else if lower.starts_with("note over ") {
        (NotePosition::Over, "note over ".len())
    } else {
        return None;
    };
    let rest = line.get(rest_start..)?;
    let (targets, text) = rest.split_once(':')?;
    let mut names = targets
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let first = ensure_participant(participants, ids, names.next()?);
    let last = names
        .next_back()
        .map(|name| ensure_participant(participants, ids, name))
        .unwrap_or(first);
    Some(Note {
        from: first,
        to: last,
        text: clean_label(text),
        position,
    })
}

// ---------------------------------------------------------------------------
// stateDiagram
// ---------------------------------------------------------------------------

fn parse_state(lines: &[&str]) -> Result<Diagram, MermaidError> {
    let mut builder = GraphBuilder::default();
    let mut direction = Direction::TopDown;
    let mut terminal_count = 0usize;
    let mut note_depth = 0usize;

    for line in &lines[1..] {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = keyword_rest(line, "direction") {
            if let Some(parsed) = Direction::parse(rest) {
                direction = parsed;
            }
            continue;
        }
        if lower.starts_with("note ") {
            note_depth += 1;
            continue;
        }
        if lower == "end note" || (note_depth > 0 && lower == "end") {
            note_depth = note_depth.saturating_sub(1);
            continue;
        }
        if note_depth > 0 || lower == "{" || lower == "}" {
            continue;
        }
        if let Some(rest) = keyword_rest(line, "state") {
            // `state "Long name" as S1`
            let (label, id) = match rest.split_once(" as ") {
                Some((label, id)) => (clean_label(label), id.trim().to_owned()),
                None => {
                    let id = rest.trim().to_owned();
                    (id.clone(), id)
                }
            };
            if !id.is_empty() {
                builder.node(&id, Some(NodeShape::Round), Some(label));
            }
            continue;
        }
        if let Some((name, description)) = line.split_once(':') {
            if !name.trim().is_empty() && !name.contains('-') {
                builder.node(
                    name.trim(),
                    Some(NodeShape::Round),
                    Some(clean_label(description)),
                );
                continue;
            }
        }
        if let Some((left, right)) = line.split_once("-->") {
            let left = left.trim();
            let (right, label) = match right.split_once(':') {
                Some((right, label)) => (right.trim(), Some(clean_label(label))),
                None => (right.trim(), None),
            };
            if right.is_empty() {
                continue;
            }
            terminal_count += 1;
            let from = if left == "[*]" {
                let id = format!("__start{terminal_count}");
                builder.node(&id, Some(NodeShape::Circle), Some(String::new()))
            } else {
                builder.node(left, Some(NodeShape::Round), None)
            };
            let to = if right == "[*]" {
                terminal_count += 1;
                let id = format!("__end{terminal_count}");
                builder.node(&id, Some(NodeShape::Circle), Some(String::new()))
            } else {
                builder.node(right, Some(NodeShape::Round), None)
            };
            builder.edges.push(FlowEdge {
                from,
                to,
                label,
                style: EdgeStyle::new(true, false, false),
            });
        }
    }
    Ok(Diagram::State(StateChart {
        direction,
        states: builder.nodes,
        transitions: builder.edges,
    }))
}

// ---------------------------------------------------------------------------
// pie
// ---------------------------------------------------------------------------

fn parse_pie(lines: &[&str]) -> Result<Diagram, MermaidError> {
    let header = lines[0];
    let mut title = None;
    let mut show_data = false;
    let rest = header
        .split_whitespace()
        .skip(1)
        .collect::<Vec<_>>()
        .join(" ");
    if !rest.is_empty() {
        if let Some(value) = rest.strip_prefix("title ") {
            title = Some(value.trim().to_owned());
        } else if rest.trim() == "showData" {
            show_data = true;
        }
    }
    let mut slices = Vec::new();
    for line in &lines[1..] {
        let lower = line.to_ascii_lowercase();
        if let Some(value) = keyword_rest(line, "title") {
            title = Some(value.to_owned());
            continue;
        }
        if lower.starts_with("showdata") {
            show_data = true;
            continue;
        }
        let Some((label, value)) = line.split_once(':') else {
            continue;
        };
        let Ok(value) = value.trim().parse::<f64>() else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        slices.push(PieSlice {
            label: clean_label(label),
            value: value.max(0.0),
        });
    }
    if slices.is_empty() || slices.iter().all(|slice| slice.value <= 0.0) {
        return Err(MermaidError::new("pie に有効なスライスがありません"));
    }
    Ok(Diagram::Pie(PieChart {
        title,
        slices,
        show_data,
    }))
}

// ---------------------------------------------------------------------------
// classDiagram
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ClassBuilder {
    classes: Vec<ClassBox>,
    ids: HashMap<String, usize>,
    relations: Vec<ClassRelation>,
}

impl ClassBuilder {
    fn class(&mut self, name: &str) -> usize {
        let name = name.trim().trim_end_matches('{').trim();
        if let Some(index) = self.ids.get(name).copied() {
            return index;
        }
        let index = self.classes.len();
        self.classes.push(ClassBox {
            name: name.to_owned(),
            members: Vec::new(),
        });
        self.ids.insert(name.to_owned(), index);
        index
    }
}

fn parse_class(lines: &[&str]) -> Result<Diagram, MermaidError> {
    let mut builder = ClassBuilder::default();
    let mut current: Option<usize> = None;
    let mut depth = 0usize;

    for line in &lines[1..] {
        if let Some(rest) = keyword_rest(line, "class") {
            let rest = rest.trim();
            if let Some(brace) = rest.find('{') {
                let name = rest[..brace].trim();
                let class_index = builder.class(name);
                // Members may start on the same line: `class A { +x }`.
                let inline = rest[brace + 1..].trim().trim_end_matches('}').trim();
                if !inline.is_empty() {
                    builder.classes[class_index].members.push(inline.to_owned());
                }
                if rest.ends_with('}') {
                    current = None;
                } else {
                    current = Some(class_index);
                    depth = 1;
                }
            } else if !rest.is_empty() {
                builder.class(rest);
            }
            continue;
        }
        if depth > 0 {
            if line.contains('}') {
                let inner = line.trim_end_matches('}').trim();
                if let Some(index) = current {
                    if !inner.is_empty() && inner != "}" {
                        builder.classes[index].members.push(inner.to_owned());
                    }
                }
                depth = 0;
                current = None;
            } else if let Some(index) = current {
                if !line.trim().is_empty() {
                    builder.classes[index].members.push(line.trim().to_owned());
                }
            }
            continue;
        }
        if let Some((left, kind, right, label)) = split_relation(line, CLASS_RELATIONS) {
            let from = builder.class(&left);
            let to = builder.class(&right);
            builder.relations.push(ClassRelation {
                from,
                to,
                label,
                kind,
            });
        }
    }

    Ok(Diagram::Class(ClassDiagram {
        classes: builder.classes,
        relations: builder.relations,
    }))
}

const CLASS_RELATIONS: &[(&str, RelationKind)] = &[
    ("<|--", RelationKind::Inheritance),
    ("--|>", RelationKind::Inheritance),
    ("<|..", RelationKind::Inheritance),
    ("..|>", RelationKind::Inheritance),
    ("*--", RelationKind::Composition),
    ("--*", RelationKind::Composition),
    ("o--", RelationKind::Aggregation),
    ("--o", RelationKind::Aggregation),
    ("..>", RelationKind::Dependency),
    ("<..", RelationKind::Dependency),
    ("-->", RelationKind::Association),
    ("<--", RelationKind::Association),
    ("..", RelationKind::Dependency),
    ("--", RelationKind::Association),
];

/// Split a relation line at the first known relation token. Returns
/// `(left, kind, right, label)`.
fn split_relation(
    line: &str,
    relations: &[(&str, RelationKind)],
) -> Option<(String, RelationKind, String, Option<String>)> {
    let mut best: Option<(usize, &str, RelationKind)> = None;
    for (token, kind) in relations {
        if let Some(index) = line.find(token) {
            if best.map(|(at, _, _)| index < at).unwrap_or(true) {
                best = Some((index, token, *kind));
            }
        }
    }
    let (index, token, kind) = best?;
    let left = line[..index].trim();
    if left.is_empty() {
        return None;
    }
    let right = &line[index + token.len()..];
    let (right, label) = match right.split_once(':') {
        Some((right, label)) => (right.trim(), Some(clean_label(label))),
        None => (right.trim(), None),
    };
    if right.is_empty() {
        return None;
    }
    Some((left.to_owned(), kind, right.to_owned(), label))
}

// ---------------------------------------------------------------------------
// erDiagram
// ---------------------------------------------------------------------------

fn parse_er(lines: &[&str]) -> Result<Diagram, MermaidError> {
    let mut entities: Vec<Entity> = Vec::new();
    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut relations = Vec::new();
    let mut current: Option<usize> = None;

    fn entity(entities: &mut Vec<Entity>, ids: &mut HashMap<String, usize>, name: &str) -> usize {
        let name = name.trim();
        if let Some(index) = ids.get(name).copied() {
            return index;
        }
        let index = entities.len();
        entities.push(Entity {
            name: name.to_owned(),
            attributes: Vec::new(),
        });
        ids.insert(name.to_owned(), index);
        index
    }

    for line in &lines[1..] {
        if let Some(index) = current {
            if line.contains('}') {
                current = None;
            } else if !line.trim().is_empty() {
                entities[index].attributes.push(line.trim().to_owned());
            }
            continue;
        }
        if let Some(name) = line.strip_suffix('{') {
            let name = name.trim();
            if !name.is_empty() {
                current = Some(entity(&mut entities, &mut ids, name));
            }
            continue;
        }
        // `CUSTOMER ||--o{ ORDER : places`
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 3 && parts[1].contains("--") {
            let from = entity(&mut entities, &mut ids, parts[0]);
            let to = entity(&mut entities, &mut ids, parts[2]);
            let rest = parts[3..].join(" ");
            let label = rest
                .trim()
                .strip_prefix(':')
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .map(clean_label);
            let (left, right) = parts[1]
                .split_once("--")
                .map(|(left, right)| (left.to_owned(), right.to_owned()))
                .unwrap_or_default();
            relations.push(ErRelation {
                from,
                to,
                label,
                left_cardinality: left,
                right_cardinality: right,
            });
            continue;
        }
        // Bare entity declaration (`CUSTOMER`).
        if parts.len() == 1 {
            entity(&mut entities, &mut ids, parts[0]);
        }
    }

    Ok(Diagram::Er(ErDiagram {
        entities,
        relations,
    }))
}

// ---------------------------------------------------------------------------
// gantt
// ---------------------------------------------------------------------------

fn parse_gantt(lines: &[&str]) -> Result<Diagram, MermaidError> {
    let mut title = None;
    let mut sections: Vec<String> = Vec::new();
    let mut tasks: Vec<GanttTask> = Vec::new();
    let mut current_section: Option<usize> = None;
    let mut next_start = 0.0f32;
    // Tag / task name -> (start, duration) for `after <id>`.
    let mut starts: HashMap<String, (f32, f32)> = HashMap::new();
    let mut base_date: Option<i64> = None;

    for line in &lines[1..] {
        let lower = line.to_ascii_lowercase();
        if let Some(value) = keyword_rest(line, "title") {
            title = Some(value.to_owned());
            continue;
        }
        if lower.starts_with("dateformat")
            || lower.starts_with("axisformat")
            || lower.starts_with("excludes")
            || lower.starts_with("todaymarker")
            || lower.starts_with("weekday")
            || lower.starts_with("tickinterval")
        {
            continue;
        }
        if let Some(value) = keyword_rest(line, "section") {
            sections.push(value.to_owned());
            current_section = Some(sections.len() - 1);
            continue;
        }
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = rest.split(',').map(str::trim).collect();
        let Some(duration_token) = tokens.last() else {
            continue;
        };
        let Some(duration) = parse_duration(duration_token) else {
            continue;
        };
        let mut start_token = if tokens.len() >= 2 {
            tokens[tokens.len() - 2]
        } else {
            ""
        };
        // Mermaid's `:tag, start, duration` form: an id/tag token is not a date
        // and does not start with `after`.
        if tokens.len() >= 3 && !looks_like_start(start_token) {
            start_token = tokens[tokens.len() - 3];
        }
        let start = if start_token.eq_ignore_ascii_case("after") {
            next_start
        } else if let Some(rest) = start_token
            .strip_prefix("after ")
            .or_else(|| start_token.strip_prefix("After "))
        {
            starts
                .get(rest.trim())
                .map(|(start, duration)| start + duration)
                .unwrap_or(next_start)
        } else if let Some(days) = parse_date(start_token) {
            if base_date.is_none() {
                base_date = Some(days);
            }
            (days - base_date.unwrap_or(days)) as f32
        } else {
            next_start
        };
        let duration = duration.max(0.1);
        tasks.push(GanttTask {
            name: name.to_owned(),
            section: current_section,
            start_day: start,
            duration_days: duration,
        });
        starts.insert(name.to_owned(), (start, duration));
        if let Some(tag) = tokens.first().filter(|tag| !tag.is_empty()) {
            starts.insert((*tag).to_owned(), (start, duration));
        }
        next_start = next_start.max(start + duration);
    }

    Ok(Diagram::Gantt(GanttChart {
        title,
        sections,
        tasks,
    }))
}

fn looks_like_start(token: &str) -> bool {
    let token = token.trim();
    token.is_empty()
        || token.to_ascii_lowercase().starts_with("after ")
        || parse_date(token).is_some()
        || token.to_ascii_lowercase().starts_with("today")
}

fn parse_duration(token: &str) -> Option<f32> {
    let token = token.trim().to_ascii_lowercase();
    // 100 years: a duration beyond this is meaningless for a gantt chart and
    // would make the layout (guides / bars) pathological.
    const MAX_DURATION_DAYS: f32 = 36_500.0;
    let (number, unit) = token.split_at(
        token
            .char_indices()
            .find(|(_, ch)| !ch.is_ascii_digit() && *ch != '.')
            .map(|(index, _)| index)
            .unwrap_or(token.len()),
    );
    let value = number.parse::<f32>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let factor = match unit.trim() {
        "" | "d" | "day" | "days" => 1.0,
        "w" | "week" | "weeks" => 7.0,
        "h" | "hour" | "hours" => 1.0 / 24.0,
        "m" | "min" | "minutes" => 1.0 / 1440.0,
        _ => return None,
    };
    let days = value * factor;
    if !days.is_finite() {
        return Some(MAX_DURATION_DAYS);
    }
    Some(days.clamp(0.0, MAX_DURATION_DAYS))
}

/// Parse `YYYY-MM-DD` (also accepts `/`) into days since the Unix epoch.
///
/// The year is restricted to `1..=9999` so the civil-date arithmetic can never
/// overflow and a hostile date cannot produce a multi-million-year axis.
fn parse_date(token: &str) -> Option<i64> {
    let token = token.trim();
    let mut parts = token.split(['-', '/']);
    let year = parts.next()?.parse::<i64>().ok()?;
    let month = parts.next()?.parse::<u32>().ok()?;
    let day = parts.next()?.parse::<u32>().ok()?;
    let mut extra = parts;
    if extra.next().is_some() {
        return None;
    }
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

/// Howard Hinnant's civil-date to days-since-epoch algorithm.
///
/// All intermediate values stay far below `i64::MAX` for the `1..=9999` range
/// enforced by [`parse_date`].
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * shifted_month + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flowchart_parses_shapes_labels_and_chains() {
        let source = "flowchart TD\n    A[開始] --> B{判定}\n    B -->|はい| C(処理)\n    C -.-> D((終了))\n    B ==> C\n";
        let Diagram::Flowchart(chart) = parse(source).expect("parse") else {
            panic!("not a flowchart");
        };
        assert_eq!(chart.direction, Direction::TopDown);
        assert_eq!(chart.nodes.len(), 4);
        assert_eq!(chart.nodes[0].shape, NodeShape::Rect);
        assert_eq!(chart.nodes[1].shape, NodeShape::Diamond);
        assert_eq!(chart.nodes[2].shape, NodeShape::Round);
        assert_eq!(chart.nodes[3].shape, NodeShape::Circle);
        assert_eq!(chart.nodes[0].label, "開始");
        assert_eq!(chart.nodes[1].label, "判定");
        assert_eq!(chart.edges.len(), 4);
        assert_eq!(chart.edges[1].to, 2);
        assert_eq!(chart.edges[1].label.as_deref(), Some("はい"));
        assert!(chart.edges[2].style.dotted && chart.edges[2].style.arrow);
        assert!(chart.edges[3].style.thick);
    }

    #[test]
    fn flowchart_chains_and_undirected_edges() {
        let chart = match parse("graph LR\nA --> B --> C\nC --- A\n").expect("parse") {
            Diagram::Flowchart(chart) => chart,
            _ => panic!("wrong kind"),
        };
        assert_eq!(chart.direction, Direction::LeftRight);
        assert_eq!(chart.edges.len(), 3);
        assert!(!chart.edges[2].style.arrow);
    }

    #[test]
    fn flowchart_subgraphs_group_their_nodes() {
        let chart = match parse(
            "flowchart TD\nsubgraph グループ1\nA[One] --> B[Two]\nend\nB --> C[Three]\n",
        )
        .expect("parse")
        {
            Diagram::Flowchart(chart) => chart,
            _ => panic!("wrong kind"),
        };
        assert_eq!(chart.subgraphs.len(), 1);
        assert_eq!(chart.subgraphs[0].title, "グループ1");
        assert_eq!(chart.nodes[0].group, Some(0));
        assert_eq!(chart.nodes[1].group, Some(0));
        assert_eq!(chart.nodes[2].group, None);
        assert_eq!(chart.nodes.len(), 3);
    }

    #[test]
    fn sequence_parses_participants_messages_notes_and_groups() {
        let source = "sequenceDiagram\nparticipant A as クライアント\nparticipant B\nA->>B: 要求\nB-->>A: 応答\nNote right of B: メモ\nloop 繰り返し\nA->B: 再送\nend\n";
        let Diagram::Sequence(chart) = parse(source).expect("parse") else {
            panic!("not sequence");
        };
        assert_eq!(chart.participants.len(), 2);
        assert_eq!(chart.participants[0].label, "クライアント");
        let messages: Vec<_> = chart
            .events
            .iter()
            .filter_map(|event| match event {
                SeqEvent::Message(message) => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].text, "要求");
        assert_eq!(messages[1].style, MessageStyle::DottedArrow);
        assert!(
            chart
                .events
                .iter()
                .any(|event| matches!(event, SeqEvent::Note(note) if note.text == "メモ"))
        );
        assert!(chart.events.iter().any(|event| matches!(
            event,
            SeqEvent::GroupStart {
                kind: GroupKind::Loop,
                ..
            }
        )));
    }

    #[test]
    fn state_diagram_parses_terminals_and_labels() {
        let Diagram::State(chart) =
            parse("stateDiagram-v2\n[*] --> Idle\nIdle --> Run : start\nRun --> [*]\n")
                .expect("parse")
        else {
            panic!("not state");
        };
        assert_eq!(chart.states.len(), 4);
        assert_eq!(chart.transitions.len(), 3);
        assert_eq!(chart.transitions[1].label.as_deref(), Some("start"));
        assert!(
            chart
                .states
                .iter()
                .any(|state| state.shape == NodeShape::Circle && state.label.is_empty())
        );
    }

    #[test]
    fn pie_parses_slices_and_total() {
        let Diagram::Pie(chart) = parse("pie title 割合\n\"A\": 30\n\"B\": 70\n").expect("parse")
        else {
            panic!("not pie");
        };
        assert_eq!(chart.title.as_deref(), Some("割合"));
        assert_eq!(chart.slices.len(), 2);
        assert_eq!(chart.total(), 100.0);
    }

    #[test]
    fn class_diagram_parses_members_and_relations() {
        let source = "classDiagram\nclass Animal {\n  +String name\n  +move()\n}\nclass Dog\nAnimal <|-- Dog\nDog --> Owner : feeds\n";
        let Diagram::Class(chart) = parse(source).expect("parse") else {
            panic!("not class");
        };
        assert_eq!(chart.classes.len(), 3);
        assert_eq!(chart.classes[0].name, "Animal");
        assert_eq!(chart.classes[0].members.len(), 2);
        assert_eq!(chart.relations.len(), 2);
        assert_eq!(chart.relations[0].kind, RelationKind::Inheritance);
        assert_eq!(chart.relations[1].label.as_deref(), Some("feeds"));
    }

    #[test]
    fn er_diagram_parses_entities_attributes_and_relations() {
        let source = "erDiagram\nCUSTOMER {\n  string name\n}\nCUSTOMER ||--o{ ORDER : places\nORDER ||--|{ LINE_ITEM : contains\n";
        let Diagram::Er(chart) = parse(source).expect("parse") else {
            panic!("not er");
        };
        assert_eq!(chart.entities.len(), 3);
        assert_eq!(chart.entities[0].attributes.len(), 1);
        assert_eq!(chart.relations.len(), 2);
        assert_eq!(chart.relations[0].label.as_deref(), Some("places"));
        assert_eq!(chart.relations[0].left_cardinality, "||");
        assert_eq!(chart.relations[0].right_cardinality, "o{");
    }

    #[test]
    fn gantt_parses_sections_and_relative_dates() {
        let source = "gantt\ntitle 計画\nsection 設計\n要件定義 :id1, 2024-01-01, 5d\n設計 :after id1, 10d\nsection 実装\nコーディング : 2024-01-20, 2w\n";
        let Diagram::Gantt(chart) = parse(source).expect("parse") else {
            panic!("not gantt");
        };
        assert_eq!(chart.title.as_deref(), Some("計画"));
        assert_eq!(chart.sections.len(), 2);
        assert_eq!(chart.tasks.len(), 3);
        assert!((chart.tasks[0].start_day - 0.0).abs() < 0.01);
        assert!((chart.tasks[0].duration_days - 5.0).abs() < 0.01);
        assert!((chart.tasks[1].start_day - 5.0).abs() < 0.01);
        assert!((chart.tasks[2].start_day - 19.0).abs() < 0.01);
        assert!((chart.tasks[2].duration_days - 14.0).abs() < 0.01);
    }

    #[test]
    fn gantt_durations_and_dates_are_bounded() {
        // A huge (but parseable) duration clamps to 100 years.
        let duration = parse_duration("999999999999d").expect("duration");
        assert!(duration <= 36_500.0, "{duration}");
        assert_eq!(parse_duration("1e30d"), None);
        // Out-of-range years are rejected instead of overflowing the civil math.
        assert_eq!(parse_date("999999999-01-01"), None);
        assert_eq!(parse_date("0-01-01"), None);
        assert!(parse_date("9999-12-31").is_some());
        assert!(parse_date("2024-01-01").is_some());
        // Gantt parsing with a hostile duration terminates immediately.
        assert!(parse("gantt\n task :a, 2024-01-01, 999999999999d\n").is_ok());
        assert!(parse("gantt\n task :a, 999999999-01-01, 5d\n").is_ok());
    }

    #[test]
    fn empty_and_unknown_sources_are_errors() {
        assert!(parse("").is_err());
        assert!(parse("   \n%% comment\n").is_err());
        assert!(parse("nonsenseDiagram\nA --> B").is_err());
        assert!(parse("pie\n").is_err());
    }

    #[test]
    fn malformed_lines_are_skipped_without_panicking() {
        let chart = match parse(
            "flowchart TD\nA --> \n--> B\nA[unclosed\nB --> C\nthis line is ignored?\n",
        ) {
            Ok(Diagram::Flowchart(chart)) => chart,
            Ok(other) => panic!("wrong kind: {other:?}"),
            Err(_) => panic!("should recover a partial flowchart"),
        };
        assert!(chart.nodes.len() >= 2);
        assert!(!chart.edges.is_empty());
    }

    #[test]
    fn day_counting_matches_known_dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2024, 1, 1), 19_723);
        assert_eq!(parse_date("2024-01-02"), Some(19_724));
        assert_eq!(parse_date("not a date"), None);
    }
}

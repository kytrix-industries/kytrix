#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Hlsl,
    Metal,
    Glsl,
}

impl Language {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hlsl => "HLSL",
            Self::Metal => "MSL",
            Self::Glsl => "GLSL",
        }
    }
}

pub struct ShaderSource {
    pub language: Language,
    pub files: Vec<(String, String)>,
}

impl ShaderSource {
    #[must_use]
    pub fn new(language: Language, files: Vec<(String, String)>) -> Self {
        Self { language, files }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub line: usize,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Ident(String),
    Number(String),
    Punct(char),
}

#[derive(Clone, Debug)]
struct Located {
    token: Token,
    line: usize,
}

#[must_use]
pub fn strip_line_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.split_inclusive('\n') {
        match line.find("//") {
            Some(index) => {
                out.push_str(&line[..index]);
                out.extend(
                    line[index..]
                        .chars()
                        .map(|ch| if ch == '\n' { '\n' } else { ' ' }),
                );
            }
            None => out.push_str(line),
        }
    }
    out
}

fn tokenize(src: &str) -> Vec<Located> {
    let mut tokens = Vec::new();
    let mut line = 1usize;
    let chars: Vec<char> = src.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\n' {
            line += 1;
            index += 1;
            continue;
        }
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            tokens.push(Located {
                token: Token::Ident(
                    chars[start..index]
                        .iter()
                        .collect::<String>()
                        .to_ascii_lowercase(),
                ),
                line,
            });
            continue;
        }
        if ch.is_ascii_digit()
            || (ch == '.' && index + 1 < chars.len() && chars[index + 1].is_ascii_digit())
        {
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric()
                    || chars[index] == '.'
                    || chars[index] == '+'
                    || chars[index] == '-')
            {
                if (chars[index] == '+' || chars[index] == '-')
                    && !matches!(chars[index - 1], 'e' | 'E')
                {
                    break;
                }
                index += 1;
            }
            tokens.push(Located {
                token: Token::Number(
                    chars[start..index]
                        .iter()
                        .collect::<String>()
                        .to_ascii_lowercase(),
                ),
                line,
            });
            continue;
        }
        tokens.push(Located {
            token: Token::Punct(ch),
            line,
        });
        index += 1;
    }
    tokens
}

const TYPE_ALIASES: &[(&str, &str)] = &[
    ("float2", "v2"),
    ("float3", "v3"),
    ("float4", "v4"),
    ("vec2", "v2"),
    ("vec3", "v3"),
    ("vec4", "v4"),
    ("uint4", "u4"),
    ("uvec4", "u4"),
    ("ivec4", "u4"),
    ("uint2", "u2"),
    ("uvec2", "u2"),
    ("float", "f"),
    ("uint", "u"),
    ("int", "i"),
    ("dfdx", "ddx"),
    ("dfdy", "ddy"),
    ("lerp", "mix"),
];

const DROPPED_KEYWORDS: &[&str] = &["inline", "static", "const", "constant"];

fn alias(word: &str) -> &str {
    TYPE_ALIASES
        .iter()
        .find(|(from, _)| *from == word)
        .map_or(word, |(_, to)| *to)
}

fn normalize(tokens: &[Located]) -> Vec<Located> {
    let mut first: Vec<Located> = Vec::with_capacity(tokens.len());
    let mut index = 0usize;
    while index < tokens.len() {
        if let Token::Ident(word) = &tokens[index].token
            && word == "root"
            && matches!(
                tokens.get(index + 1).map(|t| &t.token),
                Some(Token::Punct('.'))
            )
        {
            index += 2;
            continue;
        }
        first.push(tokens[index].clone());
        index += 1;
    }
    let mut second: Vec<Located> = Vec::with_capacity(first.len());
    for located in first {
        match &located.token {
            Token::Ident(word) if DROPPED_KEYWORDS.contains(&word.as_str()) => continue,
            Token::Ident(word) => second.push(Located {
                token: Token::Ident(alias(word).to_owned()),
                line: located.line,
            }),
            other => second.push(Located {
                token: other.clone(),
                line: located.line,
            }),
        }
    }
    drop_broadcast_constructors(&second)
}

fn drop_broadcast_constructors(tokens: &[Located]) -> Vec<Located> {
    let mut drop = vec![false; tokens.len()];
    let mut index = 0usize;
    while index + 1 < tokens.len() {
        let is_ctor = matches!(&tokens[index].token, Token::Ident(word)
            if matches!(word.as_str(), "v2" | "v3" | "v4" | "u4" | "f" | "u" | "i"));
        if is_ctor && matches!(tokens[index + 1].token, Token::Punct('(')) {
            let mut depth = 0i32;
            let mut close = None;
            let mut has_comma = false;
            let mut cursor = index + 1;
            while cursor < tokens.len() {
                match tokens[cursor].token {
                    Token::Punct('(') => depth += 1,
                    Token::Punct(')') => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(cursor);
                            break;
                        }
                    }
                    Token::Punct(',') if depth == 1 => has_comma = true,
                    _ => {}
                }
                cursor += 1;
            }
            if let Some(close) = close
                && !has_comma
                && close > index + 1
            {
                drop[index] = true;
                drop[index + 1] = true;
                drop[close] = true;
                index = close + 1;
                continue;
            }
        }
        index += 1;
    }
    tokens
        .iter()
        .enumerate()
        .filter(|(position, _)| !drop[*position])
        .map(|(_, located)| located.clone())
        .collect()
}

fn statements(tokens: &[Located]) -> Vec<Statement> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut start_line = tokens.first().map_or(0, |located| located.line);
    for located in tokens {
        match &located.token {
            Token::Punct(';') | Token::Punct('{') | Token::Punct('}') => {
                let text = current.trim().to_owned();
                if !text.is_empty() {
                    out.push(Statement {
                        line: start_line,
                        text,
                    });
                }
                current.clear();
                start_line = located.line;
            }
            token => {
                if current.is_empty() {
                    start_line = located.line;
                }
                push_token(&mut current, token);
            }
        }
    }
    let text = current.trim().to_owned();
    if !text.is_empty() {
        out.push(Statement {
            line: start_line,
            text,
        });
    }
    out
}

fn push_token(out: &mut String, token: &Token) {
    let needs_space = match token {
        Token::Punct(_) => false,
        _ => out.chars().next_back().is_some_and(|last| last != '('),
    };
    if needs_space && !out.is_empty() {
        out.push(' ');
    }
    match token {
        Token::Ident(word) | Token::Number(word) => out.push_str(word),
        Token::Punct(ch) => out.push(*ch),
    }
}

pub fn normalized_body(source: &ShaderSource, name: &str) -> Result<Vec<Statement>, String> {
    let mut last_error = String::new();
    for (file, contents) in &source.files {
        let stripped = strip_line_comments(contents);
        let tokens = tokenize(&stripped);
        let mut index = 0usize;
        while index < tokens.len() {
            let matches_name = matches!(&tokens[index].token, Token::Ident(word) if word == name);
            if matches_name {
                let mut cursor = index;
                while cursor < tokens.len() && !matches!(tokens[cursor].token, Token::Punct('{')) {
                    cursor += 1;
                }
                if cursor == tokens.len() {
                    last_error = format!(
                        "{}: 函数 `{name}` 在 {file} 里没有函数体",
                        source.language.name()
                    );
                    break;
                }
                let mut depth = 0i32;
                let mut end = None;
                for (offset, located) in tokens[cursor..].iter().enumerate() {
                    match located.token {
                        Token::Punct('{') => depth += 1,
                        Token::Punct('}') => {
                            depth -= 1;
                            if depth == 0 {
                                end = Some(cursor + offset);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let Some(end) = end else {
                    last_error = format!(
                        "{}: 函数 `{name}` 的花括号不配对（{file}）",
                        source.language.name()
                    );
                    break;
                };
                let body = normalize(&tokens[cursor + 1..end]);
                return Ok(statements(&body));
            }
            index += 1;
        }
    }
    if last_error.is_empty() {
        Err(format!(
            "{}: 找不到函数 `{name}`（已扫描 {:?}）",
            source.language.name(),
            source
                .files
                .iter()
                .map(|(file, _)| file.as_str())
                .collect::<Vec<_>>()
        ))
    } else {
        Err(last_error)
    }
}

pub const MATH_FUNCTIONS: &[&str] = &[
    "sd_rounded_rect",
    "erf_approx",
    "shadow_cdf",
    "analytic_shadow",
    "gradient_eval",
    "geometry_world",
    "aa_coverage",
    "clip_mask",
    "glyph_uv_unit",
    "glyph_quad",
    "apply_transform",
];

pub const MOTION_MATH_FUNCTIONS: &[&str] = &[
    "motion_lerp",
    "motion_round",
    "motion_spring_value",
    "motion_curve_progress",
    "motion_scale_value",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    pub function: String,
    pub expected_language: &'static str,
    pub expected_file: String,
    pub expected_line: usize,
    pub expected: String,
    pub actual_language: &'static str,
    pub actual_file: String,
    pub actual_line: usize,
    pub actual: String,
    pub statement_index: usize,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "\n  函数:       {}（第 {} 条语句）\n  期望:       {}:{}  `{}`\n  实际:       {}:{}  `{}`",
            self.function,
            self.statement_index + 1,
            self.expected_file,
            self.expected_line,
            self.expected,
            self.actual_file,
            self.actual_line,
            self.actual
        )
    }
}

pub fn compare_function(
    expected: &ShaderSource,
    actual: &ShaderSource,
    name: &str,
) -> Result<(), Mismatch> {
    let left = normalized_body(expected, name).map_err(|detail| Mismatch {
        function: name.to_owned(),
        expected_language: expected.language.name(),
        expected_file: detail.clone(),
        expected_line: 0,
        expected: detail,
        actual_language: actual.language.name(),
        actual_file: String::new(),
        actual_line: 0,
        actual: String::new(),
        statement_index: 0,
    })?;
    let right = normalized_body(actual, name).map_err(|detail| Mismatch {
        function: name.to_owned(),
        expected_language: expected.language.name(),
        expected_file: String::new(),
        expected_line: 0,
        expected: String::new(),
        actual_language: actual.language.name(),
        actual_file: detail.clone(),
        actual_line: 0,
        actual: detail,
        statement_index: 0,
    })?;
    for index in 0..left.len().max(right.len()) {
        let expected_statement = left.get(index);
        let actual_statement = right.get(index);
        let same = match (expected_statement, actual_statement) {
            (Some(left), Some(right)) => left.text == right.text,
            (None, None) => true,
            _ => false,
        };
        if !same {
            return Err(Mismatch {
                function: name.to_owned(),
                expected_language: expected.language.name(),
                expected_file: expected
                    .files
                    .first()
                    .map_or_else(String::new, |(file, _)| file.clone()),
                expected_line: expected_statement.map_or(0, |statement| statement.line),
                expected: expected_statement.map_or_else(
                    || "<缺失（左侧语句更少）>".to_owned(),
                    |statement| statement.text.clone(),
                ),
                actual_language: actual.language.name(),
                actual_file: actual
                    .files
                    .first()
                    .map_or_else(String::new, |(file, _)| file.clone()),
                actual_line: actual_statement.map_or(0, |statement| statement.line),
                actual: actual_statement.map_or_else(
                    || "<缺失（右侧语句更少）>".to_owned(),
                    |statement| statement.text.clone(),
                ),
                statement_index: index,
            });
        }
    }
    Ok(())
}

pub fn compare_math_functions(
    reference: &ShaderSource,
    others: &[&ShaderSource],
) -> Result<(), Mismatch> {
    for name in MATH_FUNCTIONS {
        for other in others {
            compare_function(reference, other, name)?;
        }
    }
    Ok(())
}

pub fn compare_motion_functions(
    reference: &ShaderSource,
    others: &[&ShaderSource],
) -> Result<(), Mismatch> {
    for name in MOTION_MATH_FUNCTIONS {
        for other in others {
            compare_function(reference, other, name)?;
        }
    }
    Ok(())
}

pub fn check_anchors(file: &str, contents: &str, anchors: &[(&str, &str)]) -> Result<(), String> {
    for (what, expected) in anchors {
        if !contents.contains(expected) {
            return Err(format!(
                "{file}: {what} 应为 `{expected}`（找不到；三端渲染状态必须一致）"
            ));
        }
    }
    Ok(())
}

pub fn check_forbidden(
    file: &str,
    contents: &str,
    forbidden: &[(&str, &str)],
) -> Result<(), String> {
    for (what, token) in forbidden {
        if contents.contains(token) {
            return Err(format!("{file}: {what} 不得出现 `{token}`"));
        }
    }
    Ok(())
}

pub const VULKAN_PUSH_CONSTANT_BYTES: u32 = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockMember {
    pub name: String,
    pub offset: u32,
    pub size: u32,
}

fn std430_vector_layout(word: &str) -> Option<(u32, u32)> {
    match word {
        "vec4" | "uvec4" | "ivec4" => Some((16, 16)),
        "vec3" | "uvec3" | "ivec3" => Some((12, 16)),
        "vec2" | "uvec2" | "ivec2" => Some((8, 8)),
        "float" | "uint" | "int" => Some((4, 4)),
        _ => None,
    }
}

fn std430_member_layout(type_word: &str, structs: &[(String, (u32, u32))]) -> Option<(u32, u32)> {
    structs
        .iter()
        .find(|(name, _)| name == type_word)
        .map(|(_, layout)| *layout)
        .or_else(|| std430_vector_layout(type_word))
}

fn std430_block_layout(
    body: &[Located],
    structs: &[(String, (u32, u32))],
) -> Result<(Vec<BlockMember>, u32, u32), String> {
    let mut members = Vec::new();
    let mut offset = 0u32;
    let mut alignment = 1u32;
    for field in field_slices(body) {
        let Some(Token::Ident(type_word)) = field.first().map(|located| &located.token) else {
            return Err("常量块成员缺少类型".to_owned());
        };
        let Some(Token::Ident(name)) = field.get(1).map(|located| &located.token) else {
            return Err(format!("常量块成员 `{type_word}` 缺少字段名"));
        };
        let Some((size, member_alignment)) = std430_member_layout(type_word, structs) else {
            return Err(format!(
                "常量块成员 `{name}` 的类型 `{type_word}` 不在 std430 布局表里"
            ));
        };
        offset = offset.next_multiple_of(member_alignment);
        members.push(BlockMember {
            name: name.clone(),
            offset,
            size,
        });
        offset += size;
        alignment = alignment.max(member_alignment);
    }
    Ok((members, offset.next_multiple_of(alignment), alignment))
}

fn std430_struct_layouts(files: &[(String, String)]) -> Result<Vec<(String, (u32, u32))>, String> {
    let mut structs: Vec<(String, (u32, u32))> = Vec::new();
    for (_, contents) in files {
        let tokens = tokenize(&strip_line_comments(contents));
        for (name, body) in struct_bodies(&tokens) {
            let (_, size, alignment) = std430_block_layout(body, &structs)?;
            structs.retain(|(existing, _)| existing != name);
            structs.push((name.to_owned(), (size, alignment)));
        }
    }
    Ok(structs)
}

fn push_block_body<'a>(tokens: &'a [Located], block: &str) -> Result<&'a [Located], String> {
    let wanted = block.to_ascii_lowercase();
    let mut index = 0usize;
    while index < tokens.len() {
        let is_push = matches!(&tokens[index].token, Token::Ident(word) if word == "push_constant");
        if !is_push {
            index += 1;
            continue;
        }
        let mut cursor = index + 1;
        let mut named = None;
        while cursor < tokens.len() {
            match &tokens[cursor].token {
                Token::Punct(';') | Token::Punct('{') => break,
                Token::Ident(word) if *word == wanted => {
                    named = Some(cursor);
                    break;
                }
                _ => {}
            }
            cursor += 1;
        }
        let Some(named) = named else {
            index += 1;
            continue;
        };
        let mut open = named;
        while open < tokens.len() && !matches!(tokens[open].token, Token::Punct('{')) {
            open += 1;
        }
        if open == tokens.len() {
            return Err(format!("push constant 块 `{block}` 缺少 `{{`"));
        }
        let mut depth = 0i32;
        for offset in 0..tokens.len() - open {
            match tokens[open + offset].token {
                Token::Punct('{') => depth += 1,
                Token::Punct('}') => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(&tokens[open + 1..open + offset]);
                    }
                }
                _ => {}
            }
        }
        return Err(format!("push constant 块 `{block}` 的花括号不配对"));
    }
    Err(format!("找不到 `push_constant` 的 `{block}` 块"))
}

pub fn std430_push_block(
    source: &ShaderSource,
    block: &str,
) -> Result<(Vec<BlockMember>, u32), String> {
    let structs = std430_struct_layouts(&source.files)?;
    let mut last_error = format!("{}: 找不到 `{block}` 块", source.language.name());
    for (file, contents) in &source.files {
        let tokens = tokenize(&strip_line_comments(contents));
        let body = match push_block_body(&tokens, block) {
            Ok(body) => body,
            Err(detail) => {
                last_error = format!("{}: {file}: {detail}", source.language.name());
                continue;
            }
        };
        let (members, bytes, _) = std430_block_layout(body, &structs).map_err(|detail| {
            format!("{}: {file} 的 `{block}`: {detail}", source.language.name())
        })?;
        return Ok((members, bytes));
    }
    Err(last_error)
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PixelLoadVariant {
    Quad,
    Rounded,
    Shadow,
    Clip,
}

#[cfg(test)]
impl PixelLoadVariant {
    const ALL: [Self; 4] = [Self::Quad, Self::Rounded, Self::Shadow, Self::Clip];

    const fn name(self) -> &'static str {
        match self {
            Self::Quad => "quad",
            Self::Rounded => "rounded",
            Self::Shadow => "shadow",
            Self::Clip => "clip",
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PixelLoadBaseline {
    variant: PixelLoadVariant,
    bytes_px: u32,
    bytes_px_one_clip: u32,
    uniform_bytes_px: u32,
    interpolant_bytes_px: u32,
}

#[cfg(test)]
const UNIFORM_READ_BYTES: u32 = 16;

#[cfg(test)]
const ROUNDED_CHANNEL_BYTES: u32 = 24;

#[cfg(test)]
const SHADOW_CHANNEL_BYTES: u32 = 40;

#[cfg(test)]
const CLIP_CHANNEL_BYTES: u32 = 56;

#[cfg(test)]
const PSO_VARIANT_BUDGET_BYTES: u32 = 68;

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PsoVariant {
    Solid,
    Rounded,
    Shadow,
    Clip,
    TextRun,
}

#[cfg(test)]
impl PsoVariant {
    const ALL: [Self; 5] = [
        Self::Solid,
        Self::Rounded,
        Self::Shadow,
        Self::Clip,
        Self::TextRun,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Rounded => "rounded",
            Self::Shadow => "shadow",
            Self::Clip => "clip",
            Self::TextRun => "text_run",
        }
    }

    const fn entry(self) -> &'static str {
        match self {
            Self::Solid => "ps_quad_solid",
            Self::Clip => "ps_quad_clip_interp",
            Self::Rounded => "ps_quad_rounded",
            Self::Shadow => "ps_quad_shadow",
            Self::TextRun => "ps_run_interp",
        }
    }

    const fn glsl_file(self) -> &'static str {
        match self {
            Self::Solid => "quad_solid.frag.glsl",
            Self::Clip => "quad_clip_interp.frag.glsl",
            Self::Rounded => "quad_rounded.frag.glsl",
            Self::Shadow => "quad_shadow.frag.glsl",
            Self::TextRun => "quad_run_interp.frag.glsl",
        }
    }

    const fn target_bytes_px(self) -> u32 {
        match self {
            Self::Solid => 8,
            Self::Rounded => 32,
            Self::Shadow => 48,
            Self::Clip => 64,
            Self::TextRun => 64,
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VariantEntryLoads {
    instance_reads_per_px: u32,
    glyph_run_reads_per_px: u32,
    glyph_quad_reads_per_px: u32,
    clip_reads_per_px: u32,
    clip_items_per_px: u32,
    uniform_reads_per_px: u32,
    texture_samples_per_px: u32,
    interpolant_bytes: u32,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PsoVariantBudget {
    variant: PsoVariant,
    instance_reads_per_px: u32,
    glyph_run_reads_per_px: u32,
    glyph_quad_reads_per_px: u32,
    clip_reads_per_px: u32,
    clip_items_per_px: u32,
    instance_bytes_px: u32,
    glyph_bytes_px: u32,
    clip_channel_bytes_px: u32,
    max_chain_bytes_px: u32,
    base_bytes_px: u32,
    current_bytes_px: u32,
    target_bytes_px: u32,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PsoVariantLedgerEntry {
    variant: PsoVariant,
    current_bytes_px: u32,
    target_bytes_px: u32,
}

#[cfg(test)]
const PSO_VARIANT_LEDGER: [PsoVariantLedgerEntry; 5] = [
    PsoVariantLedgerEntry {
        variant: PsoVariant::Solid,
        current_bytes_px: 8,
        target_bytes_px: 8,
    },
    PsoVariantLedgerEntry {
        variant: PsoVariant::Rounded,
        current_bytes_px: 8,
        target_bytes_px: 32,
    },
    PsoVariantLedgerEntry {
        variant: PsoVariant::Shadow,
        current_bytes_px: 8,
        target_bytes_px: 48,
    },
    PsoVariantLedgerEntry {
        variant: PsoVariant::Clip,
        current_bytes_px: 56,
        target_bytes_px: 64,
    },
    PsoVariantLedgerEntry {
        variant: PsoVariant::TextRun,
        current_bytes_px: 64,
        target_bytes_px: 64,
    },
];

#[cfg(test)]
fn pso_variant_budget(
    variant: PsoVariant,
    loads: &VariantEntryLoads,
    model: &ShaderPixelLoads,
) -> PsoVariantBudget {
    let instance_bytes_px = loads
        .instance_reads_per_px
        .saturating_mul(model.gpu_primitive_bytes);
    let glyph_bytes_px = loads
        .glyph_run_reads_per_px
        .saturating_mul(model.glyph_run_bytes)
        .saturating_add(
            loads
                .glyph_quad_reads_per_px
                .saturating_mul(model.glyph_quad_bytes),
        );
    let chain_bytes_px = loads
        .clip_reads_per_px
        .saturating_mul(loads.clip_items_per_px)
        .saturating_mul(model.clip_entry_bytes);
    let clip_channel_bytes_px = match variant {
        PsoVariant::Clip | PsoVariant::TextRun => chain_bytes_px,
        PsoVariant::Solid | PsoVariant::Rounded | PsoVariant::Shadow => 0,
    };
    let max_chain_bytes_px = match variant {
        PsoVariant::Solid | PsoVariant::Rounded | PsoVariant::Shadow => 0,
        PsoVariant::Clip => model.max_clip_items.saturating_mul(model.clip_entry_bytes),
        PsoVariant::TextRun => model.max_clip_items.saturating_mul(model.clip_entry_bytes),
    };
    let base_bytes_px = loads.interpolant_bytes;
    PsoVariantBudget {
        variant,
        instance_reads_per_px: loads.instance_reads_per_px,
        glyph_run_reads_per_px: loads.glyph_run_reads_per_px,
        glyph_quad_reads_per_px: loads.glyph_quad_reads_per_px,
        clip_reads_per_px: loads.clip_reads_per_px,
        clip_items_per_px: loads.clip_items_per_px,
        instance_bytes_px,
        glyph_bytes_px,
        clip_channel_bytes_px,
        max_chain_bytes_px,
        base_bytes_px,
        current_bytes_px: instance_bytes_px
            .saturating_add(glyph_bytes_px)
            .saturating_add(clip_channel_bytes_px)
            .saturating_add(base_bytes_px),
        target_bytes_px: variant.target_bytes_px(),
    }
}

#[cfg(test)]
fn validate_pso_ledger(budgets: &[PsoVariantBudget]) -> Result<(), String> {
    if budgets.len() != PSO_VARIANT_LEDGER.len() {
        return Err(format!(
            "P3c 账本有 {} 项，变体清单有 {} 项",
            budgets.len(),
            PSO_VARIANT_LEDGER.len()
        ));
    }
    for entry in PSO_VARIANT_LEDGER {
        let Some(budget) = budgets
            .iter()
            .find(|budget| budget.variant == entry.variant)
        else {
            return Err(format!("变体 `{}` 未进 P3c 账本", entry.variant.name()));
        };
        if budget.current_bytes_px != entry.current_bytes_px
            || budget.target_bytes_px != entry.target_bytes_px
        {
            return Err(format!(
                "变体 `{}` 的 bytes/px 账本漂移：注册 当前 {} / 目标 {}，实测 当前 {} / 目标 {}",
                entry.variant.name(),
                entry.current_bytes_px,
                entry.target_bytes_px,
                budget.current_bytes_px,
                budget.target_bytes_px,
            ));
        }
        if budget.target_bytes_px > PSO_VARIANT_BUDGET_BYTES {
            return Err(format!(
                "变体 `{}` 的设计目标 {} 超过任一变体上界 {}",
                entry.variant.name(),
                budget.target_bytes_px,
                PSO_VARIANT_BUDGET_BYTES
            ));
        }
        if budget.current_bytes_px > budget.target_bytes_px {
            return Err(format!(
                "已落地变体 `{}` 的当前值 {} B/px 超过目标 {}（落地必须同时更新账本）",
                entry.variant.name(),
                budget.current_bytes_px,
                budget.target_bytes_px
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
fn variant_entry_loads(
    source: &ShaderSource,
    variant: PsoVariant,
) -> Result<VariantEntryLoads, String> {
    let entry = match source.language {
        Language::Hlsl | Language::Metal => variant.entry(),
        Language::Glsl => "main",
    };
    let entry_text = function_text(source, entry)?;
    let clip_name = if entry_text.contains("clip_item_mask(") {
        "clip_item_mask"
    } else if entry_text.contains("clip_mask(") {
        "clip_mask"
    } else {
        ""
    };
    let clip_text = if clip_name.is_empty() {
        String::new()
    } else {
        function_text(source, clip_name)?
    };
    let texture_samples = match source.language {
        Language::Glsl => entry_text.matches("texture(").count(),
        Language::Hlsl | Language::Metal => entry_text.matches("sample(").count(),
    };
    let uniform_reads = entry_text.matches("frame.").count() + entry_text.matches("draw.").count();
    let clip_reads = clip_text.matches("clips[").count() as u32;
    let clip_items = if clip_reads == 0 {
        0
    } else if clip_text.contains("for(") || clip_text.contains("for (") {
        max_clip_items(source)?
    } else {
        1
    };
    let struct_name = match variant {
        PsoVariant::Solid => "SolidVsOut",
        PsoVariant::Rounded => "RoundedVsOut",
        PsoVariant::Shadow => "ShadowVsOut",
        PsoVariant::Clip => "ClipVsOut",
        PsoVariant::TextRun => "RunInterpVsOut",
    };
    let interpolant_bytes = match source.language {
        Language::Hlsl => {
            struct_interpolants_in(source, struct_name, "sv_position", "nointerpolation")?
        }
        Language::Metal => struct_interpolants_in(source, struct_name, "position", "flat")?,
        Language::Glsl => glsl_interpolants(source)?,
    };
    Ok(VariantEntryLoads {
        instance_reads_per_px: entry_text.matches("instances[").count() as u32,
        glyph_run_reads_per_px: entry_text.matches("glyph_runs[").count() as u32,
        glyph_quad_reads_per_px: entry_text.matches("glyph_quads[").count() as u32,
        clip_reads_per_px: clip_reads,
        clip_items_per_px: clip_items,
        uniform_reads_per_px: uniform_reads as u32,
        texture_samples_per_px: texture_samples as u32,
        interpolant_bytes,
    })
}

#[cfg(test)]
fn max_clip_items(source: &ShaderSource) -> Result<u32, String> {
    define_u32(source, "KYTRIX_MAX_CLIP_ITEMS")
}

#[cfg(test)]
const PIXEL_LOAD_BASELINE: [PixelLoadBaseline; 4] = [
    PixelLoadBaseline {
        variant: PixelLoadVariant::Quad,
        bytes_px: 128,
        bytes_px_one_clip: 128,
        uniform_bytes_px: 0,
        interpolant_bytes_px: 16,
    },
    PixelLoadBaseline {
        variant: PixelLoadVariant::Rounded,
        bytes_px: 128,
        bytes_px_one_clip: 128,
        uniform_bytes_px: 0,
        interpolant_bytes_px: 16,
    },
    PixelLoadBaseline {
        variant: PixelLoadVariant::Shadow,
        bytes_px: 128,
        bytes_px_one_clip: 128,
        uniform_bytes_px: 0,
        interpolant_bytes_px: 16,
    },
    PixelLoadBaseline {
        variant: PixelLoadVariant::Clip,
        bytes_px: 560,
        bytes_px_one_clip: 176,
        uniform_bytes_px: 0,
        interpolant_bytes_px: 16,
    },
];

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShaderPixelLoads {
    gpu_primitive_bytes: u32,
    clip_entry_bytes: u32,
    glyph_run_bytes: u32,
    glyph_quad_bytes: u32,
    uniform_bytes: u32,
    interpolant_bytes: u32,
    max_clip_items: u32,
    glyph_texel_bytes: u32,
    color_texel_bytes: u32,
    instance_reads_per_px: u32,
    clip_reads_per_px: u32,
    uniform_reads_per_px: u32,
    texture_samples_per_px: u32,
}

#[cfg(test)]
impl ShaderPixelLoads {
    fn bytes_px(&self, variant: PixelLoadVariant) -> u32 {
        let instance = self
            .instance_reads_per_px
            .saturating_mul(self.gpu_primitive_bytes);
        let clip = match variant {
            PixelLoadVariant::Clip => self
                .max_clip_items
                .saturating_mul(self.clip_entry_bytes)
                .saturating_mul(self.clip_reads_per_px),
            PixelLoadVariant::Quad | PixelLoadVariant::Rounded | PixelLoadVariant::Shadow => 0,
        };
        instance.saturating_add(clip)
    }

    fn bytes_px_one_clip(&self, variant: PixelLoadVariant) -> u32 {
        let instance = self
            .instance_reads_per_px
            .saturating_mul(self.gpu_primitive_bytes);
        match variant {
            PixelLoadVariant::Clip => instance
                .saturating_add(self.clip_entry_bytes.saturating_mul(self.clip_reads_per_px)),
            PixelLoadVariant::Quad | PixelLoadVariant::Rounded | PixelLoadVariant::Shadow => {
                instance
            }
        }
    }

    fn baseline(&self, variant: PixelLoadVariant) -> PixelLoadBaseline {
        PixelLoadBaseline {
            variant,
            bytes_px: self.bytes_px(variant),
            bytes_px_one_clip: self.bytes_px_one_clip(variant),
            uniform_bytes_px: self.uniform_reads_per_px.saturating_mul(UNIFORM_READ_BYTES),
            interpolant_bytes_px: self.interpolant_bytes,
        }
    }
}

#[cfg(test)]
fn field_bytes(word: &str) -> Option<u32> {
    match alias(word) {
        "v4" | "u4" => Some(16),
        "v2" | "u2" => Some(8),
        "f" | "u" | "i" => Some(4),
        "ulong" | "uint64_t" => Some(8),
        _ => None,
    }
}

#[cfg(test)]
fn block_bytes(tokens: &[Located], structs: &[(String, u32)]) -> u32 {
    let mut total = 0u32;
    let mut index = 0usize;
    while index < tokens.len() {
        let Token::Ident(word) = &tokens[index].token else {
            index += 1;
            continue;
        };
        let nested = structs
            .iter()
            .find(|(name, _)| name == word)
            .map(|(_, bytes)| *bytes);
        if let Some(bytes) = nested.or_else(|| field_bytes(word)) {
            total = total.saturating_add(bytes);
            index += 2;
        } else {
            index += 1;
        }
    }
    total
}

fn struct_bodies(tokens: &[Located]) -> Vec<(&str, &[Located])> {
    let mut bodies = Vec::new();
    let mut index = 0usize;
    while index + 1 < tokens.len() {
        let is_struct = matches!(&tokens[index].token, Token::Ident(word) if word == "struct");
        let Token::Ident(name) = &tokens[index + 1].token else {
            index += 1;
            continue;
        };
        if !is_struct {
            index += 1;
            continue;
        }
        let mut cursor = index + 2;
        while cursor < tokens.len() && !matches!(tokens[cursor].token, Token::Punct('{')) {
            cursor += 1;
        }
        if cursor >= tokens.len() {
            break;
        }
        let mut depth = 0i32;
        let mut end = None;
        for (offset, located) in tokens[cursor..].iter().enumerate() {
            match located.token {
                Token::Punct('{') => depth += 1,
                Token::Punct('}') => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(cursor + offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else {
            break;
        };
        bodies.push((name.as_str(), &tokens[cursor + 1..end]));
        index = end + 1;
    }
    bodies
}

fn field_slices(tokens: &[Located]) -> Vec<&[Located]> {
    let mut fields = Vec::new();
    let mut start = 0usize;
    for (index, located) in tokens.iter().enumerate() {
        if matches!(located.token, Token::Punct(';')) {
            if index > start {
                fields.push(&tokens[start..index]);
            }
            start = index + 1;
        }
    }
    fields
}

#[cfg(test)]
fn has_ident(tokens: &[Located], expected: &str) -> bool {
    tokens
        .iter()
        .any(|located| matches!(&located.token, Token::Ident(word) if word == expected))
}

#[cfg(test)]
fn function_text(source: &ShaderSource, name: &str) -> Result<String, String> {
    let statements = normalized_body(source, name)?;
    let mut text = String::new();
    for (index, statement) in statements.into_iter().enumerate() {
        if index > 0 {
            text.push_str("; ");
        }
        text.push_str(&statement.text);
    }
    Ok(text)
}

#[cfg(test)]
fn define_u32(source: &ShaderSource, name: &str) -> Result<u32, String> {
    for (file, contents) in &source.files {
        for line in contents.lines() {
            let Some(rest) = line.trim_start().strip_prefix("#define") else {
                continue;
            };
            let mut parts = rest.split_whitespace();
            if parts.next() != Some(name) {
                continue;
            }
            let Some(value) = parts.next() else {
                return Err(format!(
                    "{}: {file} 的 {name} 没有值",
                    source.language.name()
                ));
            };
            let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
            return digits.parse::<u32>().map_err(|error| {
                format!(
                    "{}: {file} 的 {name} 不是整数（{error}）",
                    source.language.name()
                )
            });
        }
    }
    Err(format!("{}: 找不到 #define {name}", source.language.name()))
}

#[cfg(test)]
fn strip_tokens(contents: &str) -> Vec<Located> {
    tokenize(&strip_line_comments(contents))
}

#[cfg(test)]
fn texture_texel_bytes(source: &ShaderSource, name: &str) -> Result<u32, String> {
    let contract = if name == "glyph_atlas" { 1 } else { 4 };
    for (_, contents) in &source.files {
        let tokens = strip_tokens(contents);
        for index in 0..tokens.len() {
            let matches_name = matches!(&tokens[index].token, Token::Ident(word) if word == name);
            if !matches_name || index == 0 {
                continue;
            }
            match source.language {
                Language::Glsl => {
                    let declared = matches!(&tokens[index - 1].token, Token::Ident(word) if word == "sampler2darray");
                    if declared {
                        return Ok(contract);
                    }
                }
                Language::Metal => {
                    if matches!(tokens[index - 1].token, Token::Punct('>')) {
                        return Ok(contract);
                    }
                }
                Language::Hlsl => {
                    let declared = matches!(tokens[index - 1].token, Token::Punct('>'));
                    if !declared {
                        continue;
                    }
                    let Some(Token::Ident(component)) =
                        index.checked_sub(2).map(|position| &tokens[position].token)
                    else {
                        return Err(format!(
                            "{}: {name} 的纹素类型无法解析",
                            source.language.name()
                        ));
                    };
                    let bytes = match alias(component) {
                        "f" => 1,
                        "v4" => 4,
                        other => {
                            return Err(format!(
                                "{}: {name} 的纹素类型 `{other}` 不在字节契约里",
                                source.language.name()
                            ));
                        }
                    };
                    if bytes != contract {
                        return Err(format!(
                            "{}: {name} 的纹素字节数 {bytes} 与绑定格式契约 {contract} 不一致",
                            source.language.name()
                        ));
                    }
                    return Ok(bytes);
                }
            }
        }
    }
    Err(format!(
        "{}: 找不到纹理 {name} 的声明",
        source.language.name()
    ))
}

#[cfg(test)]
fn struct_interpolants(
    source: &ShaderSource,
    position_attribute: &str,
    flat_attribute: &str,
) -> Result<u32, String> {
    for (_, contents) in &source.files {
        let tokens = strip_tokens(contents);
        for (_, body) in struct_bodies(&tokens) {
            if !has_ident(body, position_attribute) {
                continue;
            }
            let mut total = 0u32;
            for field in field_slices(body) {
                if has_ident(field, position_attribute) || has_ident(field, flat_attribute) {
                    continue;
                }
                let Some(Token::Ident(word)) = field.first().map(|located| &located.token) else {
                    continue;
                };
                total = total.saturating_add(field_bytes(word).unwrap_or(0));
            }
            return Ok(total);
        }
    }
    Err(format!(
        "{}: 找不到带 `{position_attribute}` 的顶点输出结构体",
        source.language.name()
    ))
}

#[cfg(test)]
fn struct_interpolants_in(
    source: &ShaderSource,
    struct_name: &str,
    position_attribute: &str,
    flat_attribute: &str,
) -> Result<u32, String> {
    let wanted = struct_name.to_ascii_lowercase();
    for (_, contents) in &source.files {
        let tokens = strip_tokens(contents);
        for (name, body) in struct_bodies(&tokens) {
            if name != wanted {
                continue;
            }
            if !has_ident(body, position_attribute) {
                return Err(format!(
                    "{}: 结构体 `{struct_name}` 缺少 `{position_attribute}`",
                    source.language.name()
                ));
            }
            let mut total = 0u32;
            for field in field_slices(body) {
                if has_ident(field, position_attribute) || has_ident(field, flat_attribute) {
                    continue;
                }
                let Some(Token::Ident(word)) = field.first().map(|located| &located.token) else {
                    continue;
                };
                total = total.saturating_add(field_bytes(word).unwrap_or(0));
            }
            return Ok(total);
        }
    }
    Err(format!(
        "{}: 找不到顶点输出结构体 `{struct_name}`",
        source.language.name()
    ))
}

#[cfg(test)]
fn glsl_interpolants(source: &ShaderSource) -> Result<u32, String> {
    let mut total = 0u32;
    let mut found = false;
    for (_, contents) in &source.files {
        let tokens = strip_tokens(contents);
        for index in 0..tokens.len() {
            let is_input = matches!(&tokens[index].token, Token::Ident(word) if word == "in");
            if !is_input || index == 0 {
                continue;
            }
            let declared = matches!(
                &tokens[index - 1].token,
                Token::Punct(')') | Token::Ident(_)
            );
            if !declared {
                continue;
            }
            found = true;
            if matches!(&tokens[index - 1].token, Token::Ident(word) if word == "flat") {
                continue;
            }
            let Some(Token::Ident(word)) = tokens.get(index + 1).map(|located| &located.token)
            else {
                continue;
            };
            total = total.saturating_add(field_bytes(word).unwrap_or(0));
        }
    }
    if found {
        Ok(total)
    } else {
        Err(format!(
            "{}: 找不到片元着色器的插值输入",
            source.language.name()
        ))
    }
}

#[cfg(test)]
fn interpolant_bytes(source: &ShaderSource) -> Result<u32, String> {
    match source.language {
        Language::Hlsl => struct_interpolants(source, "sv_position", "nointerpolation"),
        Language::Metal => struct_interpolants(source, "position", "flat"),
        Language::Glsl => glsl_interpolants(source),
    }
}

#[cfg(test)]
fn block_after(
    source: &ShaderSource,
    keyword: &str,
    structs: &[(String, u32)],
) -> Result<u32, String> {
    for (_, contents) in &source.files {
        let tokens = strip_tokens(contents);
        let Some(start) = tokens
            .iter()
            .position(|located| matches!(&located.token, Token::Ident(word) if word == keyword))
        else {
            continue;
        };
        let mut cursor = start;
        while cursor < tokens.len() && !matches!(tokens[cursor].token, Token::Punct('{')) {
            cursor += 1;
        }
        if cursor >= tokens.len() {
            continue;
        }
        let mut depth = 0i32;
        for (offset, located) in tokens[cursor..].iter().enumerate() {
            match located.token {
                Token::Punct('{') => depth += 1,
                Token::Punct('}') => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(block_bytes(&tokens[cursor + 1..cursor + offset], structs));
                    }
                }
                _ => {}
            }
        }
    }
    Err(format!(
        "{}: 找不到 `{keyword}` 常量块",
        source.language.name()
    ))
}

#[cfg(test)]
fn uniform_bytes(source: &ShaderSource, structs: &[(String, u32)]) -> Result<u32, String> {
    match source.language {
        Language::Hlsl => block_after(source, "cbuffer", structs),
        Language::Glsl => block_after(source, "push_constant", structs),
        Language::Metal => structs
            .iter()
            .find(|(name, _)| name == "rootuniform")
            .map(|(_, bytes)| *bytes)
            .ok_or_else(|| format!("{}: 找不到 RootUniform 结构体", source.language.name())),
    }
}

#[cfg(test)]
const REGISTERED_STORAGE_BUFFERS: [&str; 5] = [
    "instances",
    "clips",
    "glyph_runs",
    "glyph_quads",
    "transform_palette",
];

#[cfg(test)]
const ALPHA_TABLE_STORAGE_BUFFERS: [&str; 1] = ["effect_alpha"];

#[cfg(test)]
fn hlsl_storage_buffers(
    source: &ShaderSource,
    file: &str,
    tokens: &[Located],
    names: &mut Vec<String>,
) -> Result<(), String> {
    let mut index = 0usize;
    while index < tokens.len() {
        let is_declaration = matches!(&tokens[index].token, Token::Ident(word)
        if matches!(
            word.as_str(),
            "structuredbuffer" | "rwstructuredbuffer" | "byteaddressbuffer" | "rwbyteaddressbuffer"
        ));
        if !is_declaration {
            index += 1;
            continue;
        }
        let Some(close) = tokens[index..]
            .iter()
            .position(|located| matches!(located.token, Token::Punct('>')))
            .map(|offset| index + offset)
        else {
            return Err(format!(
                "{}: {file} 的 storage buffer 声明缺少 `>`",
                source.language.name()
            ));
        };
        let Some(Token::Ident(name)) = tokens.get(close + 1).map(|located| &located.token) else {
            return Err(format!(
                "{}: {file} 的 storage buffer 声明没有变量名",
                source.language.name()
            ));
        };
        names.push(name.clone());
        index = close + 2;
    }
    Ok(())
}

#[cfg(test)]
fn metal_storage_buffers(tokens: &[Located], names: &mut Vec<String>) {
    let mut index = 0usize;
    while index < tokens.len() {
        let is_device = matches!(&tokens[index].token, Token::Ident(word) if word == "device");
        if !is_device {
            index += 1;
            continue;
        }
        let mut cursor = index + 1;
        if matches!(tokens.get(cursor).map(|located| &located.token), Some(Token::Ident(word)) if word == "const" || word == "constexpr")
        {
            cursor += 1;
        }
        if !matches!(
            tokens.get(cursor).map(|located| &located.token),
            Some(Token::Ident(_))
        ) {
            index += 1;
            continue;
        }
        cursor += 1;
        let Some(star) = tokens[cursor..]
            .iter()
            .position(|located| matches!(located.token, Token::Punct('*')))
            .map(|offset| cursor + offset)
        else {
            index += 1;
            continue;
        };
        let Some(Token::Ident(name)) = tokens.get(star + 1).map(|located| &located.token) else {
            index = star + 1;
            continue;
        };
        names.push(name.clone());
        index = star + 2;
    }
}

#[cfg(test)]
fn glsl_storage_buffers(
    source: &ShaderSource,
    file: &str,
    tokens: &[Located],
    names: &mut Vec<String>,
) -> Result<(), String> {
    let mut index = 0usize;
    while index < tokens.len() {
        let is_buffer = matches!(&tokens[index].token, Token::Ident(word) if word == "buffer");
        if !is_buffer {
            index += 1;
            continue;
        }
        let mut cursor = index + 1;
        while cursor < tokens.len() && !matches!(tokens[cursor].token, Token::Punct('{')) {
            cursor += 1;
        }
        if cursor >= tokens.len() {
            return Err(format!(
                "{}: {file} 的 storage buffer 声明没有 `{{`",
                source.language.name()
            ));
        }
        let mut depth = 0i32;
        let mut position = cursor;
        while position < tokens.len() {
            match tokens[position].token {
                Token::Punct('{') => depth += 1,
                Token::Punct('}') => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Token::Ident(ref name)
                    if matches!(
                        tokens.get(position + 1).map(|located| &located.token),
                        Some(Token::Punct('['))
                    ) =>
                {
                    names.push(name.clone());
                }
                _ => {}
            }
            position += 1;
        }
        if position >= tokens.len() {
            return Err(format!(
                "{}: {file} 的 storage buffer 声明没有 `}}`",
                source.language.name()
            ));
        }
        index = cursor + 1;
    }
    Ok(())
}

#[cfg(test)]
fn storage_buffers(source: &ShaderSource) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for (file, contents) in &source.files {
        let tokens = strip_tokens(contents);
        match source.language {
            Language::Hlsl => hlsl_storage_buffers(source, file, &tokens, &mut names)?,
            Language::Metal => metal_storage_buffers(&tokens, &mut names),
            Language::Glsl => glsl_storage_buffers(source, file, &tokens, &mut names)?,
        }
    }
    if names.is_empty() {
        return Err(format!(
            "{}: 没有找到任何 storage buffer 声明",
            source.language.name()
        ));
    }
    for required in REGISTERED_STORAGE_BUFFERS {
        if !names.iter().any(|name| name == required) {
            return Err(format!(
                "{}: 取数模型要求 storage buffer `{required}` 存在（实际 {names:?}）",
                source.language.name()
            ));
        }
    }
    let extension: &[&str] = &ALPHA_TABLE_STORAGE_BUFFERS;
    for required in extension {
        if !names.iter().any(|name| name == required) {
            return Err(format!(
                "{}: 取数模型要求 storage buffer `{required}` 存在（实际 {names:?}）",
                source.language.name()
            ));
        }
    }
    for name in &names {
        if !REGISTERED_STORAGE_BUFFERS.contains(&name.as_str())
            && !extension.contains(&name.as_str())
        {
            return Err(format!(
                "{}: storage buffer `{name}` 未登记在 bytes/px 取数模型里（P3c palette 前必须先登记，否则每像素取数会被少算）",
                source.language.name()
            ));
        }
    }
    Ok(names)
}

#[cfg(test)]
fn shader_pixel_loads(source: &ShaderSource) -> Result<ShaderPixelLoads, String> {
    let mut structs: Vec<(String, u32)> = Vec::new();
    for (_, contents) in &source.files {
        let tokens = strip_tokens(contents);
        for (name, body) in struct_bodies(&tokens) {
            let bytes = block_bytes(body, &structs);
            structs.retain(|(struct_name, _)| struct_name != name);
            structs.push((name.to_owned(), bytes));
        }
    }
    let find = |name: &str| {
        structs
            .iter()
            .find(|(struct_name, _)| struct_name == name)
            .map(|(_, bytes)| *bytes)
    };
    let gpu_primitive_bytes = find("gpuprimitive")
        .ok_or_else(|| format!("{}: 找不到 GpuPrimitive 结构体", source.language.name()))?;
    let clip_entry_bytes = find("clipentry")
        .ok_or_else(|| format!("{}: 找不到 ClipEntry 结构体", source.language.name()))?;
    let glyph_run_bytes = find("gpuglyphrun")
        .ok_or_else(|| format!("{}: 找不到 GpuGlyphRun 结构体", source.language.name()))?;
    let glyph_quad_bytes = find("gpuglyphquad")
        .ok_or_else(|| format!("{}: 找不到 GpuGlyphQuad 结构体", source.language.name()))?;
    storage_buffers(source)?;
    let uniform_bytes = uniform_bytes(source, &structs)?;
    let interpolant_bytes = interpolant_bytes(source)?;
    let max_clip_items = define_u32(source, "KYTRIX_MAX_CLIP_ITEMS")?;
    let glyph_texel_bytes = texture_texel_bytes(source, "glyph_atlas")?;
    let color_texel_bytes = texture_texel_bytes(source, "color_glyph_atlas")?;
    let entry = match source.language {
        Language::Hlsl | Language::Metal => "ps_main",
        Language::Glsl => "main",
    };
    let entry_text = function_text(source, entry)?;
    let clip_text = function_text(source, "clip_mask")?;
    if !clip_text.contains("min(clip_depth, kytrix_max_clip_items)") {
        return Err(format!(
            "{}: clip_mask 必须以 min(clip_depth, KYTRIX_MAX_CLIP_ITEMS) 为上界",
            source.language.name()
        ));
    }
    let texture_samples_per_px = match source.language {
        Language::Glsl => entry_text.matches("texture(").count(),
        Language::Hlsl | Language::Metal => entry_text.matches("sample(").count(),
    };
    let shading_samples = if entry_text.contains("shade_primitive(") {
        let shading = function_text(source, "shade_primitive")?;
        match source.language {
            Language::Glsl => shading.matches("texture(").count(),
            Language::Hlsl | Language::Metal => shading.matches("sample(").count(),
        }
    } else {
        0
    };
    let texture_samples_per_px = texture_samples_per_px.saturating_add(shading_samples);
    let uniform_reads = entry_text.matches("frame.").count() + entry_text.matches("draw.").count();
    Ok(ShaderPixelLoads {
        gpu_primitive_bytes,
        clip_entry_bytes,
        glyph_run_bytes,
        glyph_quad_bytes,
        uniform_bytes,
        interpolant_bytes,
        max_clip_items,
        glyph_texel_bytes,
        color_texel_bytes,
        instance_reads_per_px: entry_text.matches("instances[").count() as u32,
        clip_reads_per_px: clip_text.matches("clips[").count() as u32,
        uniform_reads_per_px: uniform_reads as u32,
        texture_samples_per_px: texture_samples_per_px as u32,
    })
}

#[cfg(test)]
fn registered_baseline(variant: PixelLoadVariant) -> Option<PixelLoadBaseline> {
    PIXEL_LOAD_BASELINE
        .iter()
        .copied()
        .find(|baseline| baseline.variant == variant)
}

#[cfg(test)]
fn validate_baseline(loads: &ShaderPixelLoads, table: &[PixelLoadBaseline]) -> Result<(), String> {
    for variant in PixelLoadVariant::ALL {
        let Some(registered) = table
            .iter()
            .copied()
            .find(|baseline| baseline.variant == variant)
        else {
            return Err(format!("变体 `{}` 未登记 bytes/px 基线", variant.name()));
        };
        let derived = loads.baseline(variant);
        if registered != derived {
            return Err(format!(
                "变体 `{}` 的 bytes/px 漂移：注册 {registered:?}，静态模型 {derived:?}",
                variant.name()
            ));
        }
    }
    for baseline in table {
        if !PixelLoadVariant::ALL.contains(&baseline.variant) {
            return Err(format!(
                "基线表包含未定义的变体 `{}`",
                baseline.variant.name()
            ));
        }
        let duplicates = table
            .iter()
            .filter(|entry| entry.variant == baseline.variant)
            .count();
        if duplicates != 1 {
            return Err(format!(
                "变体 `{}` 重复登记 {duplicates} 次",
                baseline.variant.name()
            ));
        }
    }
    if table.len() != PixelLoadVariant::ALL.len() {
        return Err(format!(
            "基线表有 {} 项，变体清单有 {} 项",
            table.len(),
            PixelLoadVariant::ALL.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
fn current_shader_sources() -> Vec<ShaderSource> {
    vec![
        ShaderSource::new(
            Language::Hlsl,
            vec![
                (
                    "common.hlsl".to_owned(),
                    include_str!("shaders/common.hlsl").to_owned(),
                ),
                (
                    "quad.hlsl".to_owned(),
                    include_str!("shaders/quad.hlsl").to_owned(),
                ),
            ],
        ),
        ShaderSource::new(
            Language::Metal,
            vec![
                (
                    "common.metal".to_owned(),
                    include_str!("shaders/common.metal").to_owned(),
                ),
                (
                    "quad.metal".to_owned(),
                    include_str!("shaders/quad.metal").to_owned(),
                ),
            ],
        ),
        ShaderSource::new(
            Language::Glsl,
            vec![
                (
                    "common.glsl".to_owned(),
                    include_str!("shaders/common.glsl").to_owned(),
                ),
                (
                    "common.frag.glsl".to_owned(),
                    include_str!("shaders/common.frag.glsl").to_owned(),
                ),
                (
                    "quad.frag.glsl".to_owned(),
                    include_str!("shaders/quad.frag.glsl").to_owned(),
                ),
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::{
        CLIP_CHANNEL_BYTES, Language, PIXEL_LOAD_BASELINE, PSO_VARIANT_BUDGET_BYTES,
        PSO_VARIANT_LEDGER, PixelLoadVariant, PsoVariant, PsoVariantBudget, ROUNDED_CHANNEL_BYTES,
        SHADOW_CHANNEL_BYTES, ShaderPixelLoads, ShaderSource, Token, VULKAN_PUSH_CONSTANT_BYTES,
        block_bytes, check_anchors, check_forbidden, compare_function, compare_math_functions,
        compare_motion_functions, current_shader_sources, field_slices, glsl_storage_buffers,
        normalized_body, pso_variant_budget, registered_baseline, shader_pixel_loads,
        std430_push_block, strip_line_comments, strip_tokens, struct_bodies, validate_baseline,
        validate_pso_ledger, variant_entry_loads,
    };
    use crate::render::layer::LAYER_UNIFORM_DWORDS;

    fn hlsl(body: &str) -> ShaderSource {
        ShaderSource::new(
            Language::Hlsl,
            vec![("common.hlsl".to_owned(), body.to_owned())],
        )
    }

    fn glsl(body: &str) -> ShaderSource {
        ShaderSource::new(
            Language::Glsl,
            vec![("common.frag.glsl".to_owned(), body.to_owned())],
        )
    }

    fn metal(body: &str) -> ShaderSource {
        ShaderSource::new(
            Language::Metal,
            vec![("common.metal".to_owned(), body.to_owned())],
        )
    }

    #[test]
    fn stripping_comments_keeps_line_numbers() {
        let src = "a; // tail\nb;\n";
        let stripped = strip_line_comments(src);
        assert_eq!(stripped.matches('\n').count(), 2);
        assert!(!stripped.contains("tail"));
    }

    #[test]
    fn spelling_differences_normalize_away() {
        let left = hlsl(
            "float aa(float d) {\n  float w = max(fwidth(d), 1e-5);\n  return saturate(0.5 - d / w);\n}\n",
        );
        let right = glsl(
            "float aa(float d) {\n  float w = max(fwidth(d), 1e-5);\n  return saturate(0.5 - d / w);\n}\n",
        );
        assert!(compare_function(&left, &right, "aa").is_ok());

        let left = hlsl(
            "float f(float2 p, float2 h) {\n  float2 q = abs(p) - h + 2.0;\n  return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - 2.0;\n}\n",
        );
        let right = glsl(
            "float f(vec2 p, vec2 h) {\n`  vec2 q = abs(p) - h + 2.0;\n  return min(max(q.x, q.y), 0.0) + length(max(q, vec2(0.0))) - 2.0;\n}\n".replace('`', "").as_str(),
        );
        assert!(
            compare_function(&left, &right, "f").is_ok(),
            "float2/vec2 与 vec2(0.0)/0.0 必须归一化后相同"
        );

        let left = hlsl("float g() {\n  return frame.params.x;\n}\n");
        let right = glsl("float g() {\n  return root.frame.params.x;\n}\n");
        assert!(
            compare_function(&left, &right, "g").is_ok(),
            "`root.` 前缀必须被抹平"
        );
        let msl = metal("inline float g() {\n  return root.frame.params.x;\n}\n");
        assert!(compare_function(&left, &msl, "g").is_ok());
    }

    #[test]
    fn equivalent_rewrites_normalize_away() {
        let hlsl = hlsl(
            "float f(float t, float2 a, float2 b, float d) {\n  float w = length(float2(ddx(d), ddy(d)));\n  return lerp(a, b, t).x + mix(t, w, 0.5);\n}\n",
        );
        let glsl = glsl(
            "float f(float t, vec2 a, vec2 b, float d) {\n  float w = length(vec2(dFdx(d), dFdy(d)));\n  return mix(a, b, t).x + lerp(t, w, 0.5);\n}\n",
        );
        assert!(
            compare_function(&hlsl, &glsl, "f").is_ok(),
            "lerp/mix 与 ddx/dfdx 是等价改写，归一化后必须相同"
        );
        let msl = metal(
            "inline float f(float t, float2 a, float2 b, float d) {\n  float w = length(float2(dfdx(d), dfdy(d)));\n  return lerp(a, b, t).x + mix(t, w, 0.5);\n}\n",
        );
        assert!(compare_function(&hlsl, &msl, "f").is_ok());
    }

    #[test]
    fn the_math_contract_keeps_the_two_sided_shadow_and_the_scissor_clip() {
        let source = ShaderSource::new(
            Language::Glsl,
            vec![
                (
                    "common.glsl".to_owned(),
                    include_str!("shaders/common.glsl").to_owned(),
                ),
                (
                    "common.frag.glsl".to_owned(),
                    include_str!("shaders/common.frag.glsl").to_owned(),
                ),
            ],
        );

        let shadow: Vec<String> = normalized_body(&source, "analytic_shadow")
            .expect("analytic_shadow 必须可解析")
            .into_iter()
            .map(|statement| statement.text)
            .collect();
        let body = shadow.join("; ");
        assert_eq!(
            body.matches("shadow_cdf(").count(),
            5,
            "可分离高斯必须包含两条对边项（每轴 2 条 + SDF 1 条）：{body}"
        );
        assert_eq!(
            body.matches("+ half_size").count(),
            2,
            "两条对边项（x/y 轴各一条）必须存在：{body}"
        );

        let clip: Vec<String> = normalized_body(&source, "clip_mask")
            .expect("clip_mask 必须可解析")
            .into_iter()
            .map(|statement| statement.text)
            .collect();
        let body = clip.join("; ");
        assert!(
            body.contains("kytrix_clip_kind_rounded"),
            "clip_mask 必须按 meta.y 区分矩形 / 圆角项（标识符在归一化时小写）：{body}"
        );
        assert_eq!(
            body.matches("aa_coverage(").count(),
            1,
            "aa_coverage 只能乘一次（矩形项是 0/1 scissor）：{body}"
        );
        assert!(
            body.contains("floor(world_px)"),
            "矩形项必须用像素索引 floor(world_px) 判定（不得直接比 world_px）：{body}"
        );
        assert_eq!(
            body.matches("0.5").count(),
            1,
            "矩形项不得再用 ±0.5 px 的浮点像素单元比较（只剩圆角的 half_size 一处）：{body}"
        );

        let aa: Vec<String> = normalized_body(&source, "aa_coverage")
            .expect("aa_coverage 必须可解析")
            .into_iter()
            .map(|statement| statement.text)
            .collect();
        let body = aa.join("; ");
        assert!(
            body.contains("length(v2(ddx(d), ddy(d)))"),
            "AA 带宽必须是梯度模长：{body}"
        );
    }

    #[test]
    fn a_changed_constant_is_reported_with_the_first_difference() {
        let reference = hlsl(
            "float shadow(float d, float blur) {\n  float sigma = max(blur / 2.0, 0.35);\n  return 0.5 * (1.0 - erf(d / (sigma * 1.41421356)));\n}\n",
        );
        let mutated = glsl(
            "float shadow(float d, float blur) {\n  float sigma = max(blur / 3.0, 0.35);\n  return 0.5 * (1.0 - erf(d / (sigma * 1.41421356)));\n}\n",
        );
        let error = compare_function(&reference, &mutated, "shadow").expect_err("必须失败");
        assert_eq!(error.function, "shadow");
        assert_eq!(error.statement_index, 0);
        assert!(error.expected.contains("2.0"), "{error}");
        assert!(error.actual.contains("3.0"), "{error}");
        assert_eq!(error.expected_line, 2, "行号必须指向源文件的第 2 行");
        let text = error.to_string();
        assert!(text.contains("common.hlsl:2"), "{text}");
        assert!(text.contains("common.frag.glsl:2"), "{text}");
    }

    #[test]
    fn a_missing_statement_is_reported() {
        let reference =
            hlsl("float f() {\n  float a = 1.0;\n  float b = 2.0;\n  return a + b;\n}\n");
        let mutated = glsl("float f() {\n  float a = 1.0;\n  return a;\n}\n");
        let error = compare_function(&reference, &mutated, "f").expect_err("必须失败");
        assert_eq!(error.statement_index, 1);
    }

    #[test]
    fn a_missing_function_is_an_error() {
        let source = hlsl("float f() {\n  return 1.0;\n}\n");
        assert!(normalized_body(&source, "sd_rounded_rect").is_err());
        let error = compare_math_functions(&source, &[&source]).expect_err("必须失败");
        assert_eq!(error.function, "sd_rounded_rect");
    }

    #[test]
    fn render_state_anchors_must_all_be_present() {
        let windows = "SrcBlend: D3D12_BLEND_ONE, DestBlend: D3D12_BLEND_INV_SRC_ALPHA";
        let anchors = [
            ("blend src", "D3D12_BLEND_ONE"),
            ("blend dst", "D3D12_BLEND_INV_SRC_ALPHA"),
        ];
        assert!(check_anchors("windows/pipeline.rs", windows, &anchors).is_ok());
        let error = check_anchors(
            "windows/pipeline.rs",
            windows,
            &[("blend op", "D3D12_BLEND_OP_ADD")],
        )
        .expect_err("必须失败");
        assert!(error.contains("D3D12_BLEND_OP_ADD"), "{error}");
        let macos = "attachment.setBlendingEnabled(true);\nencoder.setCullMode(MTLCullMode::Back);";
        let forbidden = [("cull", "setCullMode")];
        assert!(check_forbidden("macos/pipeline.rs", macos, &forbidden).is_err());
        assert!(
            check_forbidden("macos/pipeline.rs", "setBlendingEnabled(true);", &forbidden).is_ok()
        );
    }

    #[test]
    fn the_layer_push_constant_block_fits_the_vulkan_push_limit() {
        let source = current_shader_sources()
            .into_iter()
            .find(|source| source.language == Language::Glsl)
            .expect("GLSL 源码必须在清单里");
        let (members, bytes) =
            std430_push_block(&source, "LayerPush").expect("LayerPush 块必须可解析");
        assert_eq!(
            bytes, VULKAN_PUSH_CONSTANT_BYTES,
            "LayerPush 的 std430 块必须恰好用满 Vulkan 的 128 B push constant 预算"
        );
        assert_eq!(members[0].name, "frame", "第一个成员必须是 FrameUniform");
        assert_eq!(members[0].size, 32, "FrameUniform = 2 × vec4");
        let expected = [
            ("rect", 0u32),
            ("params", 16),
            ("clip_rect", 32),
            ("clip_radius", 48),
            ("transform", 64),
            ("alpha_slot", 80),
        ];
        assert_eq!(
            members.len(),
            expected.len() + 1,
            "LayerPush = FrameUniform + 6 个 layer 成员（实际 {:?}）",
            members
                .iter()
                .map(|member| member.name.as_str())
                .collect::<Vec<_>>()
        );
        let frame_bytes = members[0].size;
        for (member, (name, offset)) in members[1..].iter().zip(expected) {
            assert_eq!(member.name, name);
            assert_eq!(
                member.offset - frame_bytes,
                offset,
                "layer 成员 `{name}` 的块内偏移必须等于 CPU 的第 {} 个 word",
                offset / 4
            );
            assert_eq!(member.size, 16, "layer 成员 `{name}` 必须是 16 B 四分量");
        }
        assert_eq!(
            bytes,
            frame_bytes + LAYER_UNIFORM_DWORDS * 4,
            "shader 块必须与 CPU 的 LAYER_UNIFORM_DWORDS 编码逐 word 对齐"
        );
    }

    #[test]
    fn a_vec3_tail_in_the_layer_push_block_breaks_the_vulkan_push_limit() {
        let common = include_str!("shaders/common.glsl").replace("\r\n", "\n");
        let mutated = common.replace(
            "    vec4 alpha_slot;\n} layer_root;",
            "    vec4 alpha_slot;\n    vec3 alpha_pad;\n} layer_root;",
        );
        assert_ne!(common, mutated, "变异必须命中 LayerPush 的成员表");
        let source = ShaderSource::new(Language::Glsl, vec![("common.glsl".to_owned(), mutated)]);
        let (_, bytes) = std430_push_block(&source, "LayerPush").expect("变异后的块必须可解析");
        assert_eq!(
            bytes, 144,
            "vec3 尾巴必须按 16 B 对齐跳到 offset 128（最后成员结束于 140 B，结构体 144 B）"
        );
        assert!(
            bytes > VULKAN_PUSH_CONSTANT_BYTES,
            "多出来的 vec3 尾巴必须被实测为越过 128 B（实测 {bytes} B）"
        );
    }

    fn pixel_loads(language: Language) -> ShaderPixelLoads {
        current_shader_sources()
            .into_iter()
            .find(|source| source.language == language)
            .map(|source| shader_pixel_loads(&source).expect("静态取数模型必须可解析"))
            .expect("三端源码必须齐全")
    }

    fn pso_budgets(source: &ShaderSource, model: &ShaderPixelLoads) -> Vec<PsoVariantBudget> {
        PsoVariant::ALL
            .iter()
            .map(|variant| {
                let loads = variant_entry_loads(source, *variant)
                    .unwrap_or_else(|error| panic!("{} 片元必须可解析：{error}", variant.name()));
                pso_variant_budget(*variant, &loads, model)
            })
            .collect()
    }

    fn hlsl_source() -> ShaderSource {
        current_shader_sources()
            .into_iter()
            .find(|source| source.language == Language::Hlsl)
            .expect("HLSL 源码必须在清单里")
    }

    #[test]
    fn the_three_shader_languages_agree_on_the_pixel_load_layout() {
        let hlsl = pixel_loads(Language::Hlsl);
        let metal = pixel_loads(Language::Metal);
        let glsl = pixel_loads(Language::Glsl);
        assert_eq!(hlsl, metal, "HLSL 与 MSL 的取数布局必须一致");
        assert_eq!(hlsl, glsl, "HLSL 与 GLSL 的取数布局必须一致");
    }

    #[test]
    fn the_current_pixel_load_layout_is_the_p0_contract() {
        let loads = pixel_loads(Language::Hlsl);
        assert_eq!(loads.gpu_primitive_bytes, 128, "GpuPrimitive = 8 × float4");
        assert_eq!(
            loads.clip_entry_bytes, 48,
            "ClipEntry = float4 + float4 + uint4"
        );
        assert_eq!(
            loads.glyph_run_bytes, 40,
            "GpuGlyphRun = 4 × float2 + uint2"
        );
        assert_eq!(
            loads.glyph_quad_bytes, 20,
            "GpuGlyphQuad = float × 2 + uint × 3"
        );
        assert_eq!(loads.uniform_bytes, 112, "Root = FrameUniform 32 + Draw 80");
        assert_eq!(loads.interpolant_bytes, 16, "插值 = local_px 8 + uv 8");
        assert_eq!(loads.max_clip_items, 9, "KYTRIX_MAX_CLIP_ITEMS = 9");
        assert_eq!(loads.glyph_texel_bytes, 1, "字形图集是 R8");
        assert_eq!(loads.color_texel_bytes, 4, "彩色字形图集是 RGBA8");
        assert_eq!(loads.instance_reads_per_px, 1, "片元每像素读一次实例");
        assert_eq!(
            loads.clip_reads_per_px, 1,
            "每层 clip 每像素读一条 ClipEntry"
        );
        assert_eq!(
            loads.uniform_reads_per_px, 0,
            "当前片元不读 cbuffer/push constant"
        );
        assert_eq!(
            loads.texture_samples_per_px, 3,
            "glyph/image/color-glyph 三个采样点"
        );
    }

    #[test]
    fn the_registered_baseline_matches_the_static_model() {
        let sources = current_shader_sources();
        assert_eq!(sources.len(), 3, "三端源码必须都在清单里");
        for source in &sources {
            let loads = shader_pixel_loads(source).expect("静态取数模型必须可解析");
            validate_baseline(&loads, &PIXEL_LOAD_BASELINE)
                .expect("P0 bytes/px 基线必须与模型一致");
        }
        assert_eq!(PIXEL_LOAD_BASELINE.len(), PixelLoadVariant::ALL.len());
        for variant in PixelLoadVariant::ALL {
            assert!(
                registered_baseline(variant).is_some(),
                "变体 `{}` 必须登记",
                variant.name()
            );
        }
        let clip = registered_baseline(PixelLoadVariant::Clip).expect("clip 必须登记");
        assert_eq!(clip.bytes_px, 560, "clip 变体取最坏 9 层");
        assert_eq!(clip.bytes_px_one_clip, 176, "clip 变体 1 层 = 128 + 48");
        let quad = registered_baseline(PixelLoadVariant::Quad).expect("quad 必须登记");
        assert_eq!(quad.bytes_px, 128);
        assert_eq!(quad.interpolant_bytes_px, 16);
        assert_eq!(quad.uniform_bytes_px, 0);
    }

    #[test]
    fn the_p3c_pso_variants_state_the_design_channel_budgets() {
        assert_eq!(ROUNDED_CHANNEL_BYTES, 24);
        assert_eq!(SHADOW_CHANNEL_BYTES, 40);
        assert_eq!(CLIP_CHANNEL_BYTES, 56, "ClipEntry 48 B + 8 B 余量");
        assert_eq!(PSO_VARIANT_BUDGET_BYTES, 68, "任一 PSO 变体的硬上界");
        assert_eq!(
            PsoVariant::ALL.len(),
            5,
            "P3c/P5 的有限变体清单：solid / rounded / shadow / clip / text_run"
        );
        for variant in PsoVariant::ALL {
            assert!(
                variant.target_bytes_px() <= PSO_VARIANT_BUDGET_BYTES,
                "变体 `{}` 的目标超过任一变体上界",
                variant.name()
            );
        }
    }

    fn glsl_variant_source(variant: PsoVariant) -> ShaderSource {
        let body = match variant.glsl_file() {
            "quad_solid.frag.glsl" => include_str!("shaders/quad_solid.frag.glsl"),
            "quad_rounded.frag.glsl" => include_str!("shaders/quad_rounded.frag.glsl"),
            "quad_shadow.frag.glsl" => include_str!("shaders/quad_shadow.frag.glsl"),
            "quad_clip_interp.frag.glsl" => include_str!("shaders/quad_clip_interp.frag.glsl"),
            "quad_run_interp.frag.glsl" => include_str!("shaders/quad_run_interp.frag.glsl"),
            other => panic!("未登记的 GLSL 变体文件 {other}"),
        };
        ShaderSource::new(
            Language::Glsl,
            vec![
                (
                    "common.glsl".to_owned(),
                    include_str!("shaders/common.glsl").to_owned(),
                ),
                (
                    "common.frag.glsl".to_owned(),
                    include_str!("shaders/common.frag.glsl").to_owned(),
                ),
                (variant.glsl_file().to_owned(), body.to_owned()),
            ],
        )
    }

    fn source_of(language: Language) -> ShaderSource {
        current_shader_sources()
            .into_iter()
            .find(|source| source.language == language)
            .expect("三端源码必须齐全")
    }

    #[test]
    fn every_pso_variant_is_landed_on_all_three_backends() {
        let hlsl = source_of(Language::Hlsl);
        let metal = source_of(Language::Metal);
        for variant in PsoVariant::ALL {
            let hlsl_loads = variant_entry_loads(&hlsl, variant)
                .unwrap_or_else(|error| panic!("HLSL {} 片元必须可解析：{error}", variant.name()));
            let metal_loads = variant_entry_loads(&metal, variant)
                .unwrap_or_else(|error| panic!("MSL {} 片元必须可解析：{error}", variant.name()));
            let glsl_loads = variant_entry_loads(&glsl_variant_source(variant), variant)
                .unwrap_or_else(|error| panic!("GLSL {} 片元必须可解析：{error}", variant.name()));
            assert_eq!(
                hlsl_loads,
                metal_loads,
                "变体 `{}` 的 MSL 片元取数必须与 HLSL 一致",
                variant.name()
            );
            assert_eq!(
                hlsl_loads,
                glsl_loads,
                "变体 `{}` 的 GLSL 片元取数必须与 HLSL 一致",
                variant.name()
            );
        }
    }

    #[test]
    fn the_p3c_variant_ledger_separates_current_values_from_design_targets() {
        let source = hlsl_source();
        let model = pixel_loads(Language::Hlsl);
        let budgets = pso_budgets(&source, &model);
        validate_pso_ledger(&budgets).expect("P3c 账本必须与注册表一致");
        let budget_of = |variant: PsoVariant| {
            budgets
                .iter()
                .find(|budget| budget.variant == variant)
                .copied()
                .expect("变体必须在账本里")
        };
        let solid = budget_of(PsoVariant::Solid);
        assert_eq!(solid.current_bytes_px, 8, "solid = 实例 0 + base 8");
        assert_eq!(solid.max_chain_bytes_px, 0, "solid 批次按条件不得有 clip");
        let rounded = budget_of(PsoVariant::Rounded);
        assert_eq!(rounded.instance_reads_per_px, 0, "rounded 片元不读实例 SRV");
        assert_eq!(rounded.instance_bytes_px, 0);
        assert_eq!(rounded.clip_channel_bytes_px, 0, "rounded 行只计自身通道");
        assert_eq!(
            rounded.max_chain_bytes_px, 0,
            "rounded 变体的批次条件要求 params1.x == 0，不存在 clip 链回退"
        );
        assert_eq!(
            rounded.current_bytes_px, 8,
            "插值器化 rounded 真实值 = 0 实例 + 8 基价"
        );
        assert_eq!(rounded.target_bytes_px, 32);
        let shadow = budget_of(PsoVariant::Shadow);
        assert_eq!(shadow.instance_reads_per_px, 0, "shadow 片元不读实例 SRV");
        assert_eq!(shadow.current_bytes_px, 8);
        assert_eq!(shadow.target_bytes_px, 48);
        assert_eq!(shadow.max_chain_bytes_px, 0);
        let clip = budget_of(PsoVariant::Clip);
        assert_eq!(clip.instance_reads_per_px, 0, "clip 插值器片元不读实例 SRV");
        assert_eq!(clip.instance_bytes_px, 0);
        assert_eq!(
            clip.base_bytes_px, 8,
            "插值基价 8：只有 local_px 是插值属性"
        );
        assert_eq!(
            clip.clip_channel_bytes_px, 48,
            "单条预合成通道 = 1 × ClipEntry"
        );
        assert_eq!(
            clip.current_bytes_px, 56,
            "clip 真实值 = 0 实例 + 48 单条 ClipEntry + 8 插值基价"
        );
        assert_eq!(clip.target_bytes_px, 64);
        assert_eq!(
            clip.max_chain_bytes_px, 432,
            "ClipBaked 回退的逐条链仍是 9 × 48"
        );
        let text_run = budget_of(PsoVariant::TextRun);
        assert_eq!(
            text_run.instance_reads_per_px, 0,
            "text run 插值器片元不读实例 SRV"
        );
        assert_eq!(
            text_run.glyph_run_reads_per_px, 0,
            "text run 插值器片元不得重读 run 头（40 B 必须走顶点率）"
        );
        assert_eq!(
            text_run.glyph_quad_reads_per_px, 0,
            "text run 插值器片元不得重读 glyph quad（20 B 必须走顶点率）"
        );
        assert_eq!(text_run.glyph_bytes_px, 0);
        assert_eq!(
            text_run.clip_channel_bytes_px, 48,
            "单条预合成通道 = 1 × ClipEntry"
        );
        assert_eq!(
            text_run.base_bytes_px, 16,
            "text run 的插值基价 = local_px 8 + uv 8（片元必须采样图集）"
        );
        assert_eq!(
            text_run.current_bytes_px, 64,
            "text run 真实值 = 0 实例/0 run 头/0 quad + 48 单条 ClipEntry + 16 插值基价"
        );
        assert_eq!(
            text_run.current_bytes_px - text_run.clip_channel_bytes_px,
            16,
            "clip0 的 text run 批次只付 16 B/px 插值基价（无 clip 通道）"
        );
        assert_eq!(
            text_run.max_chain_bytes_px, 432,
            "ClipBaked 回退的逐条链仍是 9 × 48"
        );
        assert_eq!(text_run.target_bytes_px, 64);
        for budget in &budgets {
            assert_eq!(budget.target_bytes_px, budget.variant.target_bytes_px());
            assert!(budget.target_bytes_px <= PSO_VARIANT_BUDGET_BYTES);
        }
        let registered: Vec<(PsoVariant, u32)> = PSO_VARIANT_LEDGER
            .iter()
            .map(|entry| (entry.variant, entry.current_bytes_px))
            .collect();
        let derived: Vec<(PsoVariant, u32)> = budgets
            .iter()
            .map(|budget| (budget.variant, budget.current_bytes_px))
            .collect();
        assert_eq!(
            derived, registered,
            "账本注册表必须逐变体记录当前值（solid 8 / rounded 8 / shadow 8 / clip 56 / text_run 64）"
        );
    }

    #[test]
    fn an_extra_instance_read_in_the_rounded_ps_breaks_the_p3c_ledger() {
        let model = pixel_loads(Language::Hlsl);
        let quad = include_str!("shaders/quad.hlsl")
            .replace("\r\n", "\n")
            .replace(
                "    float4 color = input.color0 * coverage;\n    float border = input.border;",
                "    float4 color = input.color0 * coverage + instances[0].color0;\n    float border = input.border;",
            );
        assert_ne!(
            include_str!("shaders/quad.hlsl").replace("\r\n", "\n"),
            quad,
            "变异必须命中 ps_quad_rounded"
        );
        let mutated = ShaderSource::new(
            Language::Hlsl,
            vec![
                (
                    "common.hlsl".to_owned(),
                    include_str!("shaders/common.hlsl").to_owned(),
                ),
                ("quad.hlsl".to_owned(), quad),
            ],
        );
        let budgets = pso_budgets(&mutated, &model);
        let rounded = budgets
            .iter()
            .find(|budget| budget.variant == PsoVariant::Rounded)
            .copied()
            .expect("rounded 必须在账本里");
        assert_eq!(
            rounded.instance_reads_per_px, 1,
            "ps_quad_rounded 多读一次实例必须被账本实测到（不是常量）"
        );
        assert_eq!(rounded.instance_bytes_px, 128);
        assert_eq!(rounded.current_bytes_px, 136, "rounded = 1 × 128 + 8");
        assert!(
            rounded.current_bytes_px > rounded.target_bytes_px,
            "多读一次实例后账本必须超目标"
        );
        let error = validate_pso_ledger(&budgets).expect_err("账本漂移必须让反向门禁红");
        assert!(error.contains("rounded"), "{error}");
    }

    #[test]
    fn an_extra_instance_read_in_the_shadow_ps_breaks_the_p3c_ledger() {
        let model = pixel_loads(Language::Hlsl);
        let quad = include_str!("shaders/quad.hlsl")
            .replace("\r\n", "\n")
            .replace(
                "    float4 color = input.color * analytic_shadow(",
                "    float4 color = (input.color + instances[0].color1) * analytic_shadow(",
            );
        assert_ne!(
            include_str!("shaders/quad.hlsl").replace("\r\n", "\n"),
            quad,
            "变异必须命中 ps_quad_shadow"
        );
        let mutated = ShaderSource::new(
            Language::Hlsl,
            vec![
                (
                    "common.hlsl".to_owned(),
                    include_str!("shaders/common.hlsl").to_owned(),
                ),
                ("quad.hlsl".to_owned(), quad),
            ],
        );
        let budgets = pso_budgets(&mutated, &model);
        let shadow = budgets
            .iter()
            .find(|budget| budget.variant == PsoVariant::Shadow)
            .copied()
            .expect("shadow 必须在账本里");
        assert_eq!(shadow.instance_reads_per_px, 1);
        assert_eq!(shadow.current_bytes_px, 136);
        let error = validate_pso_ledger(&budgets).expect_err("账本漂移必须让反向门禁红");
        assert!(error.contains("shadow"), "{error}");
    }

    #[test]
    fn the_solid_ps_reads_no_storage_bytes_per_pixel() {
        let source = current_shader_sources()
            .into_iter()
            .find(|source| source.language == Language::Hlsl)
            .expect("HLSL 源码必须在清单里");
        let loads = variant_entry_loads(&source, PsoVariant::Solid).expect("solid 片元必须可解析");
        assert_eq!(loads.instance_reads_per_px, 0, "solid 片元不得读实例 SRV");
        assert_eq!(loads.clip_reads_per_px, 0, "solid 片元不得读 clip 链");
        assert_eq!(loads.texture_samples_per_px, 0, "solid 片元不采样纹理");
        assert_eq!(
            loads.uniform_reads_per_px, 0,
            "solid 片元不读 cbuffer（base draw 常量为 0）"
        );
        assert_eq!(
            loads.interpolant_bytes, 8,
            "只有 local_px 是插值属性（8 B）；half_size/color/alpha 全 nointerpolation"
        );
    }

    #[test]
    fn the_rounded_and_shadow_ps_read_no_storage_bytes_per_pixel() {
        let source = hlsl_source();
        for variant in [PsoVariant::Rounded, PsoVariant::Shadow] {
            let loads = variant_entry_loads(&source, variant)
                .unwrap_or_else(|error| panic!("{} 片元必须可解析：{error}", variant.name()));
            assert_eq!(
                loads.instance_reads_per_px,
                0,
                "{} 片元不得读实例 SRV（插值器是唯一来源）",
                variant.name()
            );
            assert_eq!(
                loads.clip_reads_per_px,
                0,
                "{} 片元不得读 clip 链（批次要求 params1.x == 0）",
                variant.name()
            );
            assert_eq!(
                loads.texture_samples_per_px,
                0,
                "{} 片元不采样纹理",
                variant.name()
            );
            assert_eq!(
                loads.uniform_reads_per_px,
                0,
                "{} 片元不读 cbuffer（位置只在 VS 读 frame.params.yz）",
                variant.name()
            );
            assert_eq!(
                loads.interpolant_bytes,
                8,
                "{} 只有 local_px 是插值属性（8 B），其余全 nointerpolation",
                variant.name()
            );
        }
    }

    #[test]
    fn the_clip_variant_ps_reads_exactly_one_clip_entry() {
        let source = hlsl_source();
        let model = pixel_loads(Language::Hlsl);
        let loads = variant_entry_loads(&source, PsoVariant::Clip).expect("clip 片元必须可解析");
        assert_eq!(
            loads.instance_reads_per_px, 0,
            "clip 插值器片元不得读实例 SRV（插值器是唯一来源）"
        );
        assert_eq!(loads.clip_reads_per_px, 1, "每像素只读一条 ClipEntry");
        assert_eq!(loads.clip_items_per_px, 1, "预合成单条，不逐层循环");
        assert_eq!(
            loads.interpolant_bytes, 8,
            "clip 插值器只有 local_px 是插值属性（8 B），其余全 nointerpolation"
        );
        assert_eq!(loads.texture_samples_per_px, 0, "clip 插值器不采样纹理");
        assert_eq!(loads.uniform_reads_per_px, 0, "clip 插值器不读 cbuffer");
        let budget = pso_variant_budget(PsoVariant::Clip, &loads, &model);
        assert_eq!(
            budget.clip_channel_bytes_px, 48,
            "clip 通道 = 1 × ClipEntry 48 B"
        );
        assert!(
            budget.clip_channel_bytes_px <= CLIP_CHANNEL_BYTES,
            "clip 通道 {} B/px 超过预算 {CLIP_CHANNEL_BYTES}",
            budget.clip_channel_bytes_px
        );
        assert_eq!(budget.current_bytes_px, 56, "当前值 = 0 实例 + 48 + 8 基价");
        let mutated = ShaderSource::new(
            Language::Hlsl,
            vec![
                (
                    "common.hlsl".to_owned(),
                    include_str!("shaders/common.hlsl").to_owned(),
                ),
                (
                    "quad.hlsl".to_owned(),
                    include_str!("shaders/quad.hlsl").replace(
                        "clip_item_mask(input.local_px + input.center, input.clip_index)",
                        "clip_mask(input.local_px + input.center, input.clip_index, 9u)",
                    ),
                ),
            ],
        );
        let regressed =
            variant_entry_loads(&mutated, PsoVariant::Clip).expect("变异后的源码必须可解析");
        assert_eq!(
            regressed.clip_items_per_px, model.max_clip_items,
            "回到逐层链必须让 clip 项数变成 KYTRIX_MAX_CLIP_ITEMS"
        );
        let regressed_budget = pso_variant_budget(PsoVariant::Clip, &regressed, &model);
        assert_eq!(regressed_budget.clip_channel_bytes_px, 432);
        assert!(
            regressed_budget.clip_channel_bytes_px > CLIP_CHANNEL_BYTES,
            "反向门禁：逐层读 {} B/px 必须超预算",
            regressed_budget.clip_channel_bytes_px
        );
        assert!(regressed_budget.current_bytes_px > regressed_budget.target_bytes_px);
    }

    #[test]
    fn an_extra_instance_read_in_the_clip_interp_ps_breaks_the_p3c_ledger() {
        let model = pixel_loads(Language::Hlsl);
        let quad = include_str!("shaders/quad.hlsl")
            .replace("\r\n", "\n")
            .replace(
                "    color *= clip_item_mask(input.local_px + input.center, input.clip_index);",
                "    color *= clip_item_mask(input.local_px + input.center + instances[0].bounds.xy, input.clip_index);",
            );
        assert_ne!(
            include_str!("shaders/quad.hlsl").replace("\r\n", "\n"),
            quad,
            "变异必须命中 ps_quad_clip_interp"
        );
        let mutated = ShaderSource::new(
            Language::Hlsl,
            vec![
                (
                    "common.hlsl".to_owned(),
                    include_str!("shaders/common.hlsl").to_owned(),
                ),
                ("quad.hlsl".to_owned(), quad),
            ],
        );
        let budgets = pso_budgets(&mutated, &model);
        let clip = budgets
            .iter()
            .find(|budget| budget.variant == PsoVariant::Clip)
            .copied()
            .expect("clip 必须在账本里");
        assert_eq!(
            clip.instance_reads_per_px, 1,
            "ps_quad_clip_interp 多读一次实例必须被账本实测到（不是常量）"
        );
        assert_eq!(clip.instance_bytes_px, 128);
        assert_eq!(clip.current_bytes_px, 184, "clip = 1 × 128 + 48 + 8");
        assert!(
            clip.current_bytes_px > clip.target_bytes_px,
            "多读一次实例后账本必须超目标"
        );
        let error = validate_pso_ledger(&budgets).expect_err("账本漂移必须让反向门禁红");
        assert!(error.contains("clip"), "{error}");
    }

    #[test]
    fn the_text_run_ps_reads_no_glyph_storage_per_pixel() {
        let source = hlsl_source();
        let model = pixel_loads(Language::Hlsl);
        let loads =
            variant_entry_loads(&source, PsoVariant::TextRun).expect("text run 片元必须可解析");
        assert_eq!(
            loads.glyph_run_reads_per_px, 0,
            "text run 插值器片元不得读 run 头（VS 逐顶点读一次后走 nointerpolation）"
        );
        assert_eq!(
            loads.glyph_quad_reads_per_px, 0,
            "text run 插值器片元不得读 glyph quad（几何/UV 由 VS 顶点率解码）"
        );
        assert_eq!(
            loads.instance_reads_per_px, 0,
            "text run 插值器不读实例 SRV"
        );
        assert_eq!(loads.clip_reads_per_px, 1, "每像素最多读一条 ClipEntry");
        assert_eq!(loads.clip_items_per_px, 1, "clip0/单条 clip，不循环");
        assert_eq!(
            loads.texture_samples_per_px, 2,
            "glyph 与 color glyph 两个采样点"
        );
        assert_eq!(loads.uniform_reads_per_px, 0, "text run 片元不读 cbuffer");
        assert_eq!(
            loads.interpolant_bytes, 16,
            "local_px + uv 两个插值属性（16 B）；其余 run/quad 常量全 nointerpolation"
        );
        let budget = pso_variant_budget(PsoVariant::TextRun, &loads, &model);
        assert_eq!(budget.glyph_bytes_px, 0);
        assert_eq!(budget.clip_channel_bytes_px, 48);
        assert_eq!(budget.base_bytes_px, 16);
        assert_eq!(budget.current_bytes_px, 64);
        assert_eq!(budget.current_bytes_px, budget.target_bytes_px);
    }

    #[test]
    fn an_extra_glyph_run_read_in_the_text_run_ps_breaks_the_p3c_ledger() {
        let model = pixel_loads(Language::Hlsl);
        let quad = include_str!("shaders/quad.hlsl")
            .replace("\r\n", "\n")
            .replace(
                "    float2 world_px = input.local_px + input.origin + input.half_size;",
                "    float2 world_px = input.local_px + input.origin + input.half_size + glyph_runs[0].clip_lo;",
            );
        assert_ne!(
            include_str!("shaders/quad.hlsl").replace("\r\n", "\n"),
            quad,
            "变异必须命中 ps_run_interp"
        );
        let mutated = ShaderSource::new(
            Language::Hlsl,
            vec![
                (
                    "common.hlsl".to_owned(),
                    include_str!("shaders/common.hlsl").to_owned(),
                ),
                ("quad.hlsl".to_owned(), quad),
            ],
        );
        let budgets = pso_budgets(&mutated, &model);
        let text_run = budgets
            .iter()
            .find(|budget| budget.variant == PsoVariant::TextRun)
            .copied()
            .expect("text_run 必须在账本里");
        assert_eq!(
            text_run.glyph_run_reads_per_px, 1,
            "ps_run_interp 重读 run 头必须被账本实测到（不是常量）"
        );
        assert_eq!(text_run.glyph_bytes_px, 40, "run 头 = 40 B/px");
        assert_eq!(
            text_run.current_bytes_px, 104,
            "text run 重读 run 头 = 40 + 48 + 16 = 104"
        );
        assert!(
            text_run.current_bytes_px > text_run.target_bytes_px,
            "重读 run 头后账本必须超目标"
        );
        let error = validate_pso_ledger(&budgets).expect_err("账本漂移必须让反向门禁红");
        assert!(error.contains("text_run"), "{error}");
    }

    #[test]
    fn an_extra_glyph_quad_read_in_the_text_run_ps_breaks_the_p3c_ledger() {
        let model = pixel_loads(Language::Hlsl);
        let quad = include_str!("shaders/quad.hlsl")
            .replace("\r\n", "\n")
            .replace(
                "    float2 world_px = input.local_px + input.origin + input.half_size;",
                "    float2 world_px = input.local_px + input.origin + input.half_size + float2(glyph_quads[0].x, 0.0);",
            );
        assert_ne!(
            include_str!("shaders/quad.hlsl").replace("\r\n", "\n"),
            quad,
            "变异必须命中 ps_run_interp"
        );
        let mutated = ShaderSource::new(
            Language::Hlsl,
            vec![
                (
                    "common.hlsl".to_owned(),
                    include_str!("shaders/common.hlsl").to_owned(),
                ),
                ("quad.hlsl".to_owned(), quad),
            ],
        );
        let budgets = pso_budgets(&mutated, &model);
        let text_run = budgets
            .iter()
            .find(|budget| budget.variant == PsoVariant::TextRun)
            .copied()
            .expect("text_run 必须在账本里");
        assert_eq!(text_run.glyph_quad_reads_per_px, 1);
        assert_eq!(text_run.glyph_bytes_px, 20, "glyph quad = 20 B/px");
        assert_eq!(
            text_run.current_bytes_px, 84,
            "text run 重读 glyph quad = 20 + 48 + 16 = 84"
        );
        assert!(text_run.current_bytes_px > text_run.target_bytes_px);
        let error = validate_pso_ledger(&budgets).expect_err("账本漂移必须让反向门禁红");
        assert!(error.contains("text_run"), "{error}");
    }

    #[test]
    fn a_solid_ps_that_reads_the_instance_srv_breaks_the_bytes_px_budget() {
        let quad = include_str!("shaders/quad.hlsl")
            .replace("\r\n", "\n")
            .replace(
                "    float coverage = aa_coverage(d_outer);\n    return apply_gamma",
                "    float coverage = aa_coverage(d_outer) + instances[0].bounds.x;\n    return apply_gamma",
            );
        assert_ne!(
            include_str!("shaders/quad.hlsl").replace("\r\n", "\n"),
            quad,
            "变异必须命中 solid 片元"
        );
        let source = ShaderSource::new(
            Language::Hlsl,
            vec![
                (
                    "common.hlsl".to_owned(),
                    include_str!("shaders/common.hlsl").to_owned(),
                ),
                ("quad.hlsl".to_owned(), quad),
            ],
        );
        let model = pixel_loads(Language::Hlsl);
        let loads =
            variant_entry_loads(&source, PsoVariant::Solid).expect("变异后的源码必须可解析");
        assert_eq!(loads.instance_reads_per_px, 1);
        let budget = pso_variant_budget(PsoVariant::Solid, &loads, &model);
        assert_eq!(budget.instance_bytes_px, 128);
        assert!(
            budget.current_bytes_px > budget.target_bytes_px,
            "solid 片元读实例 SRV 必须让 bytes/px 断言失败（实测 {}）",
            budget.current_bytes_px
        );
    }

    #[test]
    fn an_unregistered_variant_fails_the_baseline_check() {
        let loads = pixel_loads(Language::Hlsl);
        let partial = [
            PIXEL_LOAD_BASELINE[0],
            PIXEL_LOAD_BASELINE[1],
            PIXEL_LOAD_BASELINE[2],
        ];
        let error = validate_baseline(&loads, &partial).expect_err("缺少 clip 变体必须失败");
        assert!(error.contains("clip"), "{error}");
        let duplicated = [
            PIXEL_LOAD_BASELINE[0],
            PIXEL_LOAD_BASELINE[1],
            PIXEL_LOAD_BASELINE[2],
            PIXEL_LOAD_BASELINE[3],
            PIXEL_LOAD_BASELINE[3],
        ];
        let error = validate_baseline(&loads, &duplicated).expect_err("重复登记必须失败");
        assert!(error.contains("重复") || error.contains("项"), "{error}");
    }

    #[test]
    fn a_grown_instance_struct_changes_the_primitive_variants() {
        let common = include_str!("shaders/common.hlsl")
            .replace("\r\n", "\n")
            .replace(
                "    float4 uv;\n    float4 clip_rect;\n};",
                "    float4 uv;\n    float4 clip_rect;\n    float4 extra;\n};",
            );
        let source = ShaderSource::new(
            Language::Hlsl,
            vec![
                ("common.hlsl".to_owned(), common),
                (
                    "quad.hlsl".to_owned(),
                    include_str!("shaders/quad.hlsl").to_owned(),
                ),
            ],
        );
        let loads = shader_pixel_loads(&source).expect("变异后的源码必须仍可解析");
        assert_eq!(loads.gpu_primitive_bytes, 144);
        assert_eq!(loads.bytes_px(PixelLoadVariant::Quad), 144);
        assert_eq!(loads.bytes_px(PixelLoadVariant::Clip), 576);
        let error = validate_baseline(&loads, &PIXEL_LOAD_BASELINE)
            .expect_err("结构体长大必须让基线断言失败");
        assert!(error.contains("quad"), "{error}");
    }

    #[test]
    fn a_longer_clip_loop_raises_the_clip_variant() {
        let common = include_str!("shaders/common.hlsl").replace(
            "#define KYTRIX_MAX_CLIP_ITEMS 9u",
            "#define KYTRIX_MAX_CLIP_ITEMS 10u",
        );
        let source = ShaderSource::new(
            Language::Hlsl,
            vec![
                ("common.hlsl".to_owned(), common),
                (
                    "quad.hlsl".to_owned(),
                    include_str!("shaders/quad.hlsl").to_owned(),
                ),
            ],
        );
        let loads = shader_pixel_loads(&source).expect("变异后的源码必须仍可解析");
        assert_eq!(loads.max_clip_items, 10);
        assert_eq!(loads.bytes_px(PixelLoadVariant::Clip), 608);
        assert_eq!(loads.bytes_px_one_clip(PixelLoadVariant::Clip), 176);
        let error = validate_baseline(&loads, &PIXEL_LOAD_BASELINE)
            .expect_err("clip 上界变大必须让基线断言失败");
        assert!(error.contains("clip"), "{error}");
    }

    #[test]
    fn a_shader_without_the_clip_loop_bound_is_rejected() {
        let common = include_str!("shaders/common.hlsl")
            .replace("\r\n", "\n")
            .replace(
                "    uint limit = min(clip_depth, KYTRIX_MAX_CLIP_ITEMS);\n",
                "",
            );
        let source = ShaderSource::new(
            Language::Hlsl,
            vec![
                ("common.hlsl".to_owned(), common),
                (
                    "quad.hlsl".to_owned(),
                    include_str!("shaders/quad.hlsl").to_owned(),
                ),
            ],
        );
        let error = shader_pixel_loads(&source).expect_err("缺循环上界必须报错");
        assert!(error.contains("clip_mask"), "{error}");
    }

    fn gpu_gate_constant(source: &str, name: &str) -> u32 {
        let needle = format!("const {name}: u32 = ");
        for line in source.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix(&needle) else {
                continue;
            };
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            return digits
                .parse()
                .unwrap_or_else(|_| panic!("gpu_gate 常量 {name} 必须是十进制整数"));
        }
        panic!("examples/gpu_gate.rs 里找不到常量 {name}");
    }

    #[test]
    fn the_gpu_gate_constants_match_the_shader_model() {
        let gate = include_str!("../../examples/gpu_gate/gate.rs");
        let loads = pixel_loads(Language::Hlsl);
        assert_eq!(
            gpu_gate_constant(gate, "INSTANCE_BYTES"),
            loads.gpu_primitive_bytes,
            "gpu_gate 的实例字节必须等于 GpuPrimitive 的静态尺寸"
        );
        assert_eq!(
            gpu_gate_constant(gate, "CLIP_ENTRY_BYTES"),
            loads.clip_entry_bytes,
            "gpu_gate 的 clip 条目字节必须等于 ClipEntry 的静态尺寸"
        );
        assert_eq!(
            gpu_gate_constant(gate, "MAX_CLIP_ITEMS"),
            loads.max_clip_items,
            "gpu_gate 的最坏 clip 层数必须等于 KYTRIX_MAX_CLIP_ITEMS"
        );
        assert_eq!(
            gpu_gate_constant(gate, "CLIP_SENTINEL_ENTRIES"),
            1,
            "clip 上传表的第一项是 sentinel（engine 口径：sentinel + 真实链）"
        );
        assert_eq!(
            gpu_gate_constant(gate, "CLIP_SINGLE_ITEMS"),
            1,
            "clip_single 档的单条预合成只读 1 条 ClipEntry"
        );
        let instance_bytes = gpu_gate_constant(gate, "INSTANCE_BYTES");
        let clip_entry_bytes = gpu_gate_constant(gate, "CLIP_ENTRY_BYTES");
        let max_clip_items = gpu_gate_constant(gate, "MAX_CLIP_ITEMS");
        let clip_single_items = gpu_gate_constant(gate, "CLIP_SINGLE_ITEMS");
        for variant in [PixelLoadVariant::Quad, PixelLoadVariant::Clip] {
            let clip_items = match variant {
                PixelLoadVariant::Clip => max_clip_items,
                PixelLoadVariant::Quad | PixelLoadVariant::Rounded | PixelLoadVariant::Shadow => 0,
            };
            let gate_bytes_px = instance_bytes + clip_items * clip_entry_bytes;
            let baseline = registered_baseline(variant).expect("变体必须登记 bytes/px");
            assert_eq!(
                gate_bytes_px,
                baseline.bytes_px,
                "gpu_gate 的 uber bytes_px 算式（variant={}）必须与 shader_contract 基线一致",
                variant.name()
            );
        }
        let source = hlsl_source();
        let model = pixel_loads(Language::Hlsl);
        let budgets = pso_budgets(&source, &model);
        let budget_of = |variant: PsoVariant| {
            budgets
                .iter()
                .find(|budget| budget.variant == variant)
                .copied()
                .expect("变体必须在账本里")
        };
        assert_eq!(
            gpu_gate_constant(gate, "SOLID_BYTES_PX"),
            budget_of(PsoVariant::Solid).current_bytes_px,
            "gpu_gate 的 solid bytes/px 必须等于 P3c 账本当前值"
        );
        assert_eq!(
            gpu_gate_constant(gate, "ROUNDED_BYTES_PX"),
            budget_of(PsoVariant::Rounded).current_bytes_px,
            "gpu_gate 的 rounded 档已切到插值器 PSO，bytes/px 必须等于账本当前值"
        );
        assert_eq!(
            gpu_gate_constant(gate, "SHADOW_BYTES_PX"),
            budget_of(PsoVariant::Shadow).current_bytes_px,
            "gpu_gate 的 shadow 档已切到插值器 PSO，bytes/px 必须等于账本当前值"
        );
        assert_eq!(
            gpu_gate_constant(gate, "CLIP_INTERP_BYTES_PX"),
            budget_of(PsoVariant::Clip).current_bytes_px,
            "gpu_gate 的 clip_interp 档 bytes/px 必须等于 P3c 账本的 clip 当前值（56）"
        );

        assert_eq!(
            instance_bytes + clip_single_items * clip_entry_bytes,
            gpu_gate_constant(gate, "CLIP_SINGLE_BYTES_PX"),
            "gpu_gate 的 clip_single 档（插值器关闭，走 quad_clip 回退）bytes/px = 128 实例 + 48 单条"
        );
        assert_eq!(
            gpu_gate_constant(gate, "TEXT_RUN_BYTES_PX"),
            budget_of(PsoVariant::TextRun).current_bytes_px,
            "gpu_gate 的 text_run 档已切到 run 插值器 PSO，bytes/px 必须等于账本当前值"
        );
        assert_eq!(
            gpu_gate_constant(gate, "TEXT_RUN_UBER_BYTES_PX"),
            loads.glyph_run_bytes + loads.glyph_quad_bytes + clip_entry_bytes,
            "gpu_gate 的 text_run_uber 档（插值器关闭，走旧 quad_run）bytes/px = 40 run 头 + 20 quad + 48 单条 clip"
        );
    }

    #[test]
    fn an_unregistered_storage_buffer_fails_the_model() {
        let common = include_str!("shaders/common.hlsl").replace(
            "StructuredBuffer<ClipEntry> clips : register(t1);",
            "StructuredBuffer<ClipEntry> clips : register(t1);\nStructuredBuffer<float4> palette : register(t5);",
        );
        let source = ShaderSource::new(
            Language::Hlsl,
            vec![
                ("common.hlsl".to_owned(), common),
                (
                    "quad.hlsl".to_owned(),
                    include_str!("shaders/quad.hlsl").to_owned(),
                ),
            ],
        );
        let error = shader_pixel_loads(&source).expect_err("未登记的 storage buffer 必须报错");
        assert!(error.contains("palette"), "{error}");
    }

    #[test]
    fn a_missing_storage_buffer_declaration_fails_the_model() {
        let common = include_str!("shaders/common.hlsl")
            .replace("StructuredBuffer<ClipEntry> clips : register(t1);", "");
        let source = ShaderSource::new(
            Language::Hlsl,
            vec![
                ("common.hlsl".to_owned(), common),
                (
                    "quad.hlsl".to_owned(),
                    include_str!("shaders/quad.hlsl").to_owned(),
                ),
            ],
        );
        let error = shader_pixel_loads(&source).expect_err("缺 clips 声明必须报错");
        assert!(error.contains("clips"), "{error}");
    }

    fn motion_kernel_source() -> ShaderSource {
        ShaderSource::new(
            Language::Glsl,
            vec![(
                "motion.comp.glsl".to_owned(),
                include_str!("shaders/motion.comp.glsl").to_owned(),
            )],
        )
    }

    #[test]
    fn the_vulkan_motion_kernel_binds_the_shared_motion_layout() {
        let source = motion_kernel_source();
        let tokens = strip_tokens(&source.files[0].1);
        let mut names = Vec::new();
        glsl_storage_buffers(&source, "motion.comp.glsl", &tokens, &mut names)
            .expect("motion.comp.glsl 的 storage buffer 声明必须可解析");
        assert_eq!(
            names,
            vec![
                "motion_tracks",
                "base_palette",
                "base_alpha",
                "alpha_pairs",
                "transform_slots",
                "motion_palette",
                "motion_alpha",
                "report_entries",
                "report_header",
                "motion_layer_alpha",
                "motion_layer_transform",
            ],
            "Vulkan compute 的 11 个 storage buffer 必须按 motion_gpu.rs 的 binding 0..10 顺序"
        );
    }

    #[test]
    fn the_vulkan_motion_kernel_matches_the_shared_byte_layout() {
        let source = motion_kernel_source();
        let tokens = strip_tokens(&source.files[0].1);
        let bodies = struct_bodies(&tokens);
        let size_of = |name: &str| {
            let body = bodies
                .iter()
                .find(|(struct_name, _)| *struct_name == name)
                .map(|(_, body)| *body)
                .unwrap_or_else(|| panic!("motion.comp.glsl 缺少结构体 {name}"));
            block_bytes(body, &[])
        };
        assert_eq!(
            size_of("gpumotiontrack"),
            crate::render::motion_gpu::MOTION_TRACK_BYTES as u32,
            "GpuMotionTrack 的 GLSL std430 尺寸必须等于共享布局（96 B）"
        );
        assert_eq!(
            size_of("gpumotionalphapair"),
            crate::render::motion_gpu::MOTION_ALPHA_PAIR_BYTES as u32,
            "GpuMotionAlphaPair 的 GLSL std430 尺寸必须等于共享布局（16 B）"
        );
        assert_eq!(
            size_of("gpumotionreportentry"),
            crate::render::motion_gpu::MOTION_REPORT_ENTRY_BYTES as u32,
            "GpuMotionReportEntry 的 GLSL std430 尺寸必须等于共享布局（32 B）"
        );
        assert_eq!(
            super::block_after(&source, "push_constant", &[]).expect("MotionRoot push constant"),
            64,
            "MotionRoot push constants 必须是 16 × u32 = 64 B（与 D3D12 b0 / Metal buffer(9) 同语义）"
        );
    }

    const MOTION_TRACK_FIELDS: [&str; 12] = [
        "from",
        "to",
        "start_ns",
        "duration_ns",
        "generation",
        "slot",
        "kind",
        "curve",
        "effect",
        "divisor",
        "channel",
        "spring",
    ];

    fn motion_track_fields(source: &ShaderSource) -> (Vec<String>, u32) {
        for (_, contents) in &source.files {
            let tokens = strip_tokens(contents);
            for (name, body) in struct_bodies(&tokens) {
                if name != "gpumotiontrack" {
                    continue;
                }
                let names = field_slices(body)
                    .iter()
                    .filter_map(|field| match field.get(1).map(|located| &located.token) {
                        Some(Token::Ident(field_name)) => Some(field_name.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                return (names, block_bytes(body, &[]));
            }
        }
        panic!("{}: 找不到 GpuMotionTrack 结构体", source.language.name());
    }

    #[test]
    fn the_three_motion_shaders_share_the_track_layout() {
        let hlsl = ShaderSource::new(
            Language::Hlsl,
            vec![(
                "motion.hlsl".to_owned(),
                include_str!("shaders/motion.hlsl").to_owned(),
            )],
        );
        let metal = ShaderSource::new(
            Language::Metal,
            vec![(
                "motion.metal".to_owned(),
                include_str!("shaders/motion.metal").to_owned(),
            )],
        );
        let glsl = motion_kernel_source();
        for source in [&hlsl, &metal, &glsl] {
            let (fields, bytes) = motion_track_fields(source);
            assert_eq!(
                fields,
                MOTION_TRACK_FIELDS.to_vec(),
                "{} 的 GpuMotionTrack 字段顺序必须与 CPU 布局一致",
                source.language.name()
            );
            assert_eq!(
                bytes,
                crate::render::motion_gpu::MOTION_TRACK_BYTES as u32,
                "{} 的 GpuMotionTrack 字节步进必须等于 MOTION_TRACK_BYTES",
                source.language.name()
            );
        }
    }

    #[test]
    fn the_three_motion_shaders_share_the_curve_math() {
        let hlsl = ShaderSource::new(
            Language::Hlsl,
            vec![(
                "motion.hlsl".to_owned(),
                include_str!("shaders/motion.hlsl").to_owned(),
            )],
        );
        let metal = ShaderSource::new(
            Language::Metal,
            vec![(
                "motion.metal".to_owned(),
                include_str!("shaders/motion.metal").to_owned(),
            )],
        );
        let glsl = motion_kernel_source();
        compare_motion_functions(&hlsl, &[&metal, &glsl])
            .unwrap_or_else(|mismatch| panic!("三端 motion 曲线函数体不一致{mismatch}"));
    }
}

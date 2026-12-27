//! Voice commands, Rosebush's own and those of apps, written like Rhasspy's `sentences.ini`. Each sentence becomes a graph, and what someone
//! said is the cheapest way through it. `docs/apps.md` explains the syntax to the people who write apps.
use rosebush_protocol::apps::Strip;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};

/// For all sentences of an app, with everything that rules, slots and alternatives add.
const MAX_PARTS: usize = 10_000;
/// Longer ones are not commands.
const MAX_WORDS: usize = 50;
const MAX_DEPTH: usize = 32;
/// The longest number is like "minus nine hundred and ninety nine thousand nine hundred and ninety nine".
const MAX_NUMBER_WORDS: usize = 12;
/// What `"strip": true` leaves out.
const FILLERS: [&str; 16] = ["a", "an", "the", "please", "can you", "could you", "would you", "will you", "thank you", "thanks", "um", "uh", "er", "hey", "okay", "kindly"];

/// One word as it is compared, and where it is in the text.
struct Word {
    text: String,
    start: usize,
    end: usize,
}

/// Makes "It's 50%, OK?" into "its", "50", "percent" and "okay". Speech recognition is free to write any of these.
fn words(text: &str) -> Vec<Word> {
    fn finish(found: &mut Vec<Word>, word: &mut String, start: usize, end: usize) {
        if !word.is_empty() {
            let text = std::mem::take(word);
            found.push(Word { text: if text == "ok" { "okay".into() } else { text }, start, end });
        }
    }
    let letters: Vec<(usize, char)> = text.char_indices().collect();
    let digit = |index: usize| letters.get(index).is_some_and(|(_, letter)| letter.is_ascii_digit());
    let (mut found, mut word, mut start, mut end) = (Vec::new(), String::new(), 0, 0);
    for (index, &(at, letter)) in letters.iter().enumerate() {
        let after = at + letter.len_utf8();
        if letter.is_alphanumeric() {
            if word.is_empty() {
                start = at;
            }
            word.extend(letter.to_lowercase());
            end = after;
        } else if matches!(letter, '\'' | '’') && !word.is_empty() {
            // "What's" and "whats" are the same.
        } else if matches!(letter, '.' | ',') && index > 0 && digit(index - 1) && digit(index + 1) {
            let is_thousands = letter == ',' && digit(index + 2) && digit(index + 3) && !digit(index + 4);
            if !is_thousands {
                word.push('.');
            }
        } else {
            finish(&mut found, &mut word, start, end);
            let name = match letter {
                '%' => "percent",
                '°' => "degrees",
                '-' | '−' if digit(index + 1) && (index == 0 || letters[index - 1].1.is_whitespace()) => "minus",
                _ => continue,
            };
            found.push(Word { text: name.into(), start: at, end: after });
        }
    }
    finish(&mut found, &mut word, start, end);
    found
}

/// Only the words, as they are compared.
pub fn plain(text: &str) -> Vec<String> {
    words(text).into_iter().map(|word| word.text).collect()
}

/// Reads "42", "minus five" or "one hundred and twenty". English only.
fn number(words: &[Word]) -> Option<i64> {
    const UNITS: [&str; 20] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
    const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    let (first, rest) = words.split_first()?;
    if matches!(first.text.as_str(), "minus" | "negative") {
        return if rest.first().is_some_and(|word| matches!(word.text.as_str(), "minus" | "negative")) { None } else { number(rest).map(|number| -number) };
    }
    if rest.is_empty() && first.text.chars().all(|letter| letter.is_ascii_digit()) {
        return first.text.parse().ok();
    }
    if rest.is_empty() && first.text == "zero" {
        return Some(0);
    }
    let (mut thousands, mut current, mut before) = (0, 0, "");
    for (index, word) in words.iter().enumerate() {
        let word = word.text.as_str();
        if let Some(unit) = UNITS.iter().position(|unit| *unit == word) {
            let fits = match unit {
                0 => false,
                1..=9 => current % 10 == 0 && current % 100 != 10,
                _ => current % 100 == 0,
            };
            if !fits {
                return None;
            }
            current += unit as i64;
        } else if let Some(ten) = TENS.iter().position(|ten| *ten == word) {
            if current % 100 != 0 {
                return None;
            }
            current += (ten as i64 + 2) * 10;
        } else {
            match word {
                "a" if index == 0 && matches!(rest.first().map(|word| word.text.as_str()), Some("hundred" | "thousand")) => current = 1,
                "hundred" if (1..=9).contains(&current) => current *= 100,
                "thousand" if current > 0 && thousands == 0 => (thousands, current) = (current * 1000, 0),
                "and" if matches!(before, "hundred" | "thousand") && index + 1 < words.len() => {}
                _ => return None,
            }
        }
        before = word;
    }
    Some(thousands + current)
}

// Reading

#[derive(Debug)]
enum Part {
    /// What it sounds like, and how the app wrote it.
    Text(Vec<String>, String),
    Range { min: i64, max: i64, step: i64 },
    /// Any words, at least one.
    Anything,
    Sequence(Vec<Part>),
    Choice(Vec<Part>),
    Optional(Box<Part>),
    Slot(String),
    /// The intent, if it is another one, and the name.
    Rule(Option<String>, String),
    /// With another value than what was said, if there is one.
    Tag(Box<Part>, String, Option<String>),
    Replace(Box<Part>, String),
}

struct Parser {
    letters: Vec<char>,
    at: usize,
    depth: usize,
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|letter| letter.is_alphanumeric() || "_-".contains(letter))
}

/// Intents can have dots in their names as well.
fn is_intent(name: &str) -> bool {
    !name.is_empty() && name.split('.').all(is_name)
}

fn is_special(letter: char) -> bool {
    "()[]{}<>|:$*".contains(letter)
}

impl Parser {
    fn read(text: &str) -> Result<Part, String> {
        let mut parser = Self { letters: text.chars().collect(), at: 0, depth: 0 };
        let part = parser.choice()?;
        match parser.peek() {
            Some(letter) => Err(format!("\"{letter}\" has no beginning")),
            None => Ok(part),
        }
    }

    fn peek(&self) -> Option<char> {
        self.letters.get(self.at).copied()
    }

    fn take_while(&mut self, wanted: impl Fn(char) -> bool) -> String {
        let start = self.at;
        while self.peek().is_some_and(&wanted) {
            self.at += 1;
        }
        self.letters[start..self.at].iter().collect()
    }

    /// Everything up to this letter, which is dropped.
    fn until(&mut self, end: char) -> Result<String, String> {
        let text = self.take_while(|letter| letter != end);
        self.expect(end)?;
        Ok(text.trim().to_owned())
    }

    fn expect(&mut self, wanted: char) -> Result<(), String> {
        if self.peek() != Some(wanted) {
            return Err(format!("\"{wanted}\" is missing"));
        }
        self.at += 1;
        Ok(())
    }

    fn choice(&mut self) -> Result<Part, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("there are too many brackets inside each other".into());
        }
        let mut choices = vec![self.sequence()?];
        while self.peek() == Some('|') {
            self.at += 1;
            choices.push(self.sequence()?);
        }
        self.depth -= 1;
        Ok(if choices.len() == 1 { choices.remove(0) } else { Part::Choice(choices) })
    }

    fn sequence(&mut self) -> Result<Part, String> {
        let mut parts = Vec::new();
        loop {
            self.take_while(char::is_whitespace);
            match self.peek() {
                None | Some('|' | ')' | ']') => return Ok(Part::Sequence(parts)),
                Some(_) => parts.push(self.item()?),
            }
        }
    }

    fn item(&mut self) -> Result<Part, String> {
        let letter = self.peek().unwrap_or_default();
        if "([<$*".contains(letter) {
            self.at += 1;
        }
        let mut part = match letter {
            '(' => {
                let inner = self.choice()?;
                self.expect(')')?;
                inner
            }
            '[' => {
                let inner = self.choice()?;
                self.expect(']')?;
                Part::Optional(Box::new(inner))
            }
            '<' => {
                let name = self.until('>')?;
                let (intent, rule) = name.rsplit_once('.').map_or((None, name.as_str()), |(intent, rule)| (Some(intent.to_owned()), rule));
                Part::Rule(intent, rule.to_owned())
            }
            '$' => Part::Slot(self.take_while(|letter| is_name(&letter.to_string()))),
            '*' => Part::Anything,
            // Says something that nobody said.
            ':' => Part::Sequence(Vec::new()),
            '{' => return Err("a \"{\" has to follow a word or a bracket without a space".into()),
            '}' | '>' => return Err(format!("\"{letter}\" has no beginning")),
            _ => {
                let text = self.take_while(|letter| !letter.is_whitespace() && !is_special(letter));
                if let Some((_, converter)) = text.split_once('!')
                    && converter.starts_with(char::is_alphabetic)
                {
                    return Err(format!("Rosebush has no converters such as \"!{converter}\""));
                }
                match range(&text)? {
                    Some(range) => range,
                    None => Part::Text(plain(&text), text),
                }
            }
        };
        loop {
            match self.peek() {
                Some(':') => {
                    self.at += 1;
                    let text = if self.peek() == Some('(') {
                        self.at += 1;
                        self.until(')')?
                    } else {
                        self.take_while(|letter| !letter.is_whitespace() && !is_special(letter))
                    };
                    part = Part::Replace(Box::new(part), text);
                }
                Some('{') => {
                    self.at += 1;
                    let tag = self.until('}')?;
                    let (name, value) = tag.split_once(':').map_or((tag.as_str(), None), |(name, value)| (name.trim(), Some(value.trim().to_owned())));
                    if !is_name(name) {
                        return Err(format!("\"{name}\" cannot be the name of a tag"));
                    }
                    part = Part::Tag(Box::new(part), name.to_owned(), value);
                }
                _ => return Ok(part),
            }
        }
    }
}

/// "0..100" or, in steps, "0..100,5".
fn range(text: &str) -> Result<Option<Part>, String> {
    let Some((min, rest)) = text.split_once("..") else { return Ok(None) };
    let Ok(min) = min.parse::<i64>() else { return Ok(None) };
    let (max, step) = rest.split_once(',').unwrap_or((rest, "1"));
    match (max.parse::<i64>(), step.parse::<i64>()) {
        (Ok(max), Ok(step)) if max >= min && step > 0 => Ok(Some(Part::Range { min, max, step })),
        _ => Err(format!("\"{text}\" is not a range of numbers, such as 0..100 or 0..100,5")),
    }
}

// Building

/// What a way through the graph says when it comes by.
#[derive(Clone, Debug)]
enum Mark {
    Nothing,
    Say(String),
    /// A tag or a replacement begins.
    Open,
    Tag(String, Option<String>),
    Replace(String),
}

#[derive(Debug)]
enum Step {
    Free,
    Word(String),
    Range { min: i64, max: i64, step: i64 },
    Anything,
}

#[derive(Debug)]
struct Edge {
    to: usize,
    step: Step,
    mark: Mark,
}

/// Starts at 0 and ends at the last state. Edges never lead back, except that anything can follow anything.
struct Sentence {
    intent: String,
    states: Vec<Vec<Edge>>,
}

struct Builder<'a> {
    rules: &'a HashMap<(String, String), Part>,
    slots: &'a HashMap<String, Part>,
    states: Vec<Vec<Edge>>,
    /// Counts for all sentences together.
    parts: usize,
}

impl Builder<'_> {
    fn add(&mut self) -> usize {
        self.states.push(Vec::new());
        self.states.len() - 1
    }

    fn link(&mut self, from: usize, to: usize, step: Step, mark: Mark) {
        self.states[from].push(Edge { to, step, mark });
    }

    /// Goes on from this state and returns where it ends. States are added in order, so that `Sentence::hear` can go through them once.
    fn build(&mut self, part: &Part, from: usize, intent: &str, depth: usize) -> Result<usize, String> {
        self.parts += 1;
        if self.parts > MAX_PARTS {
            return Err(format!("all sentences together have more than {MAX_PARTS} parts"));
        }
        if depth > MAX_DEPTH * 4 {
            return Err("a rule or slot contains itself".into());
        }
        let depth = depth + 1;
        Ok(match part {
            Part::Text(words, text) => {
                let mut at = from;
                for (index, word) in words.iter().enumerate() {
                    let next = self.add();
                    let mark = if index == 0 { Mark::Say(text.clone()) } else { Mark::Nothing };
                    self.link(at, next, Step::Word(word.clone()), mark);
                    at = next;
                }
                at
            }
            Part::Range { min, max, step } => {
                let next = self.add();
                self.link(from, next, Step::Range { min: *min, max: *max, step: *step }, Mark::Nothing);
                next
            }
            Part::Anything => {
                let next = self.add();
                self.link(from, next, Step::Anything, Mark::Nothing);
                self.link(next, next, Step::Anything, Mark::Nothing);
                // So that whatever follows does not count as part of it.
                let end = self.add();
                self.link(next, end, Step::Free, Mark::Nothing);
                end
            }
            Part::Sequence(parts) => {
                let mut at = from;
                for part in parts {
                    at = self.build(part, at, intent, depth)?;
                }
                at
            }
            Part::Choice(parts) => {
                let mut ends = Vec::new();
                for part in parts {
                    // Each starts at a state of its own, because "anything" loops there.
                    let start = self.add();
                    self.link(from, start, Step::Free, Mark::Nothing);
                    ends.push(self.build(part, start, intent, depth)?);
                }
                let end = self.add();
                ends.into_iter().for_each(|from| self.link(from, end, Step::Free, Mark::Nothing));
                end
            }
            Part::Optional(part) => {
                let last = self.build(part, from, intent, depth)?;
                let end = self.add();
                self.link(last, end, Step::Free, Mark::Nothing);
                if last != from {
                    self.link(from, end, Step::Free, Mark::Nothing);
                }
                end
            }
            Part::Slot(name) => {
                let slots = self.slots;
                let part = slots.get(name).ok_or_else(|| format!("there is no slot \"${name}\""))?;
                self.build(part, from, intent, depth)?
            }
            Part::Rule(other, name) => {
                let (rules, intent) = (self.rules, other.as_deref().unwrap_or(intent));
                let part = rules.get(&(intent.to_owned(), name.clone())).ok_or_else(|| format!("[{intent}] has no rule \"{name}\""))?;
                self.build(part, from, intent, depth)?
            }
            Part::Tag(part, name, value) => self.enclose(part, from, intent, depth, Mark::Tag(name.clone(), value.clone()))?,
            Part::Replace(part, text) => self.enclose(part, from, intent, depth, Mark::Replace(text.clone()))?,
        })
    }

    fn enclose(&mut self, part: &Part, from: usize, intent: &str, depth: usize, mark: Mark) -> Result<usize, String> {
        let start = self.add();
        self.link(from, start, Step::Free, Mark::Open);
        let last = self.build(part, start, intent, depth)?;
        let end = self.add();
        self.link(last, end, Step::Free, mark);
        Ok(end)
    }
}

// Hearing

/// Words that only "anything" took, then words that were left out. The least is the best.
type Cost = (usize, usize);

/// How a state was reached: from which state, after how many words, and by which edge. Without one, a word was left out.
#[derive(Clone, Copy)]
struct Reached {
    cost: Cost,
    from: usize,
    heard: usize,
    edge: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub intent: String,
    /// After replacing and leaving out.
    pub text: String,
    /// What was said, without the wake word.
    pub heard: String,
    pub slots: Map<String, Value>,
}

enum Piece {
    Text(String),
    Number(i64),
}

impl Sentence {
    /// It would take every word away from Home Assistant.
    fn takes_everything(&self) -> bool {
        let mut reached = vec![false; self.states.len()];
        reached[0] = true;
        for state in 0..self.states.len() {
            if reached[state] {
                self.states[state].iter().filter(|edge| matches!(edge.step, Step::Free | Step::Anything)).for_each(|edge| reached[edge.to] = true);
            }
        }
        reached.last() == Some(&true)
    }

    fn hear(&self, text: &str, words: &[Word], strip: &[Vec<String>], better_than: Option<Cost>) -> Option<(Cost, Command)> {
        let count = self.states.len();
        let mut reached: Vec<Option<Reached>> = vec![None; count * (words.len() + 1)];
        let left_out: Vec<Vec<usize>> = (0..words.len()).map(|at| strip.iter().filter(|filler| words.len() - at >= filler.len() && filler.iter().zip(&words[at..]).all(|(filler, word)| *filler == word.text)).map(Vec::len).collect()).collect();
        reached[0] = Some(Reached { cost: (0, 0), from: 0, heard: 0, edge: None });
        for heard in 0..=words.len() {
            for state in 0..count {
                let Some(Reached { cost, .. }) = reached[heard * count + state] else { continue };
                let mut reach = |to: usize, more: usize, cost: Cost, edge: Option<usize>| {
                    let known = &mut reached[(heard + more) * count + to];
                    if known.is_none_or(|known| cost < known.cost) {
                        *known = Some(Reached { cost, from: state, heard, edge });
                    }
                };
                for (index, edge) in self.states[state].iter().enumerate() {
                    match &edge.step {
                        Step::Free => reach(edge.to, 0, cost, Some(index)),
                        Step::Word(word) if words.get(heard).is_some_and(|heard| heard.text == *word) => reach(edge.to, 1, cost, Some(index)),
                        Step::Anything if heard < words.len() => reach(edge.to, 1, (cost.0 + 1, cost.1), Some(index)),
                        Step::Range { min, max, step } => {
                            for more in 1..=MAX_NUMBER_WORDS.min(words.len() - heard) {
                                if number(&words[heard..heard + more]).is_some_and(|number| (*min..=*max).contains(&number) && (number - min) % step == 0) {
                                    reach(edge.to, more, cost, Some(index));
                                }
                            }
                        }
                        Step::Word(_) | Step::Anything => {}
                    }
                }
                for &more in left_out.get(heard).into_iter().flatten() {
                    reach(state, more, (cost.0, cost.1 + more), None);
                }
            }
        }
        let cost = reached.last().copied().flatten()?.cost;
        if better_than.is_some_and(|best| cost >= best) {
            return None;
        }
        let (mut way, mut state, mut heard) = (Vec::new(), count - 1, words.len());
        while (state, heard) != (0, 0) {
            let step = reached[heard * count + state]?;
            if let Some(edge) = step.edge {
                way.push((&self.states[step.from][edge], step.from, step.heard, heard));
            }
            (state, heard) = (step.from, step.heard);
        }
        way.reverse();
        Some((cost, self.tell(text, words, &way)))
    }

    /// Follows the way with its edges, the states where they begin, and the words from and to which they go.
    fn tell(&self, text: &str, words: &[Word], way: &[(&Edge, usize, usize, usize)]) -> Command {
        let (mut pieces, mut opened, mut slots) = (Vec::new(), Vec::new(), Map::new());
        let join = |pieces: &[Piece]| {
            let texts = pieces.iter().map(|piece| match piece {
                Piece::Text(text) => text.clone(),
                Piece::Number(number) => number.to_string(),
            });
            texts.filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ")
        };
        let mut anything = 0;
        for (edge, from, start, end) in way {
            match &edge.step {
                Step::Range { .. } => pieces.extend(number(&words[*start..*end]).map(Piece::Number)),
                Step::Anything => {
                    // As it was said, with its capitals and whatever is between its words.
                    if edge.to == *from {
                        pieces.pop();
                    } else {
                        anything = words[*start].start;
                    }
                    pieces.push(Piece::Text(text[anything..words[end - 1].end].to_owned()));
                }
                Step::Free | Step::Word(_) => {}
            }
            match &edge.mark {
                Mark::Nothing => {}
                Mark::Say(text) => pieces.push(Piece::Text(text.clone())),
                Mark::Open => opened.push(pieces.len()),
                Mark::Replace(text) => {
                    pieces.truncate(opened.pop().unwrap_or_default());
                    pieces.push(Piece::Text(text.clone()));
                }
                Mark::Tag(name, value) => {
                    let inside = &pieces[opened.pop().unwrap_or_default()..];
                    let value = match (value, inside) {
                        (Some(value), _) => Value::from(value.as_str()),
                        (None, []) => continue,
                        (None, [Piece::Number(number)]) => Value::from(*number),
                        (None, inside) => Value::from(join(inside)),
                    };
                    slots.insert(name.clone(), value);
                }
            }
        }
        Command { intent: self.intent.clone(), text: join(&pieces), heard: text.to_owned(), slots }
    }
}

/// All voice commands of one app, or Rosebush's own.
pub struct Commands {
    sentences: Vec<Sentence>,
    strip: Vec<Vec<String>>,
}

impl Commands {
    pub fn new(text: &str, slots: &BTreeMap<String, Vec<String>>, strip: &Strip) -> Result<Self, String> {
        let mut known = HashMap::new();
        for (name, values) in slots {
            let values = values.iter().map(|value| Parser::read(value).map_err(|error| format!("Slot \"{name}\", \"{value}\": {error}"))).collect::<Result<_, _>>()?;
            known.insert(name.clone(), Part::Choice(values));
        }
        let (mut rules, mut sentences, mut intent) = (HashMap::new(), Vec::new(), String::new());
        for (index, line) in text.lines().enumerate() {
            let (line, wrong) = (line.trim(), |error: String| format!("Line {}: {error}", index + 1));
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            // "[please] water it" is a sentence. Rhasspy wants "\[" there, which works too.
            if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')).map(str::trim)
                && is_intent(name)
            {
                name.clone_into(&mut intent);
                continue;
            }
            if intent.is_empty() {
                return Err(wrong("a name in square brackets has to come first, such as [Water]".into()));
            }
            if let Some((name, rule)) = line.split_once('=').filter(|(name, _)| is_name(name.trim())) {
                let rule = Parser::read(rule).map_err(wrong)?;
                if rules.insert((intent.clone(), name.trim().to_owned()), rule).is_some() {
                    return Err(wrong(format!("[{intent}] has two rules \"{}\"", name.trim())));
                }
            } else {
                let line = if line.starts_with("\\[") { &line[1..] } else { line };
                sentences.push((index + 1, intent.clone(), Parser::read(line).map_err(wrong)?));
            }
        }
        let mut builder = Builder { rules: &rules, slots: &known, states: Vec::new(), parts: 0 };
        let mut built = Vec::new();
        for (line, intent, part) in sentences {
            let start = builder.add();
            let last = builder.build(&part, start, &intent, 0).map_err(|error| format!("Line {line}: {error}"))?;
            // The end is the last state.
            let end = builder.add();
            builder.link(last, end, Step::Free, Mark::Nothing);
            let sentence = Sentence { intent, states: std::mem::take(&mut builder.states) };
            if sentence.takes_everything() {
                return Err(format!("Line {line}: the sentence needs at least one word that has to be said"));
            }
            built.push(sentence);
        }
        let strip = match strip {
            Strip::Usual(false) => Vec::new(),
            Strip::Usual(true) => FILLERS.iter().map(|filler| plain(filler)).collect(),
            Strip::Words(fillers) => fillers.iter().map(|filler| plain(filler)).filter(|filler| !filler.is_empty()).collect(),
        };
        Ok(Self { sentences: built, strip })
    }
}

/// Finds the app that these words are for. The sentence that names most of them wins, then the one with the fewest left out, then the first.
/// `phrase` is the wake word, if there was one. The recording can still contain the end of it.
pub fn find<'a>(apps: impl IntoIterator<Item = (&'a String, &'a Commands)>, text: &str, phrase: &str) -> Option<(String, Command)> {
    let mut words = words(text);
    let phrase = plain(phrase);
    if let Some(rest) = (0..phrase.len()).map(|start| &phrase[start..]).find(|rest| words.len() >= rest.len() && rest.iter().zip(&words).all(|(wake, word)| *wake == word.text)) {
        words.drain(..rest.len());
    }
    if words.is_empty() || words.len() > MAX_WORDS {
        return None;
    }
    let start = words[0].start;
    words.iter_mut().for_each(|word| (word.start, word.end) = (word.start - start, word.end - start));
    let text = text[start..].trim_end();
    let mut best: Option<(Cost, String, Command)> = None;
    for (app, commands) in apps {
        for sentence in &commands.sentences {
            if let Some((cost, command)) = sentence.hear(text, &words, &commands.strip, best.as_ref().map(|(cost, ..)| *cost)) {
                best = Some((cost, app.clone(), command));
            }
        }
    }
    best.map(|(_, app, command)| (app, command))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn commands(text: &str, strip: Strip) -> Commands {
        let slots = [("plant".to_owned(), vec!["basil".to_owned(), "([pepper] mint):mint".to_owned()]), ("none".to_owned(), Vec::new())].into();
        Commands::new(text, &slots, &strip).unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    fn hear(commands: &Commands, text: &str) -> Option<Command> {
        find([(&"app".to_owned(), commands)], text, "Hey Jarvis").map(|(_, command)| command)
    }

    /// The text and the slots for one sentence, if it fits.
    fn try_out(sentence: &str, strip: Strip, text: &str) -> Option<(String, Value)> {
        hear(&commands(&format!("[Test]\n{sentence}"), strip), text).map(|command| (command.text, Value::Object(command.slots)))
    }

    #[test]
    fn sentences_have_choices_options_and_tags() {
        let lights = "turn [the] (kitchen | living room){room} (light | lights):light (on | off){state}";
        let usual = |text| try_out(lights, Strip::default(), text);
        assert_eq!(usual("Turn the living room lights on."), Some(("turn the living room light on".into(), json!({"room": "living room", "state": "on"}))));
        assert_eq!(usual("Hey Jarvis, turn kitchen light OFF!"), Some(("turn kitchen light off".into(), json!({"room": "kitchen", "state": "off"}))));
        assert_eq!(usual("Jarvis. Turn kitchen light off").unwrap().1["state"], "off");
        for text in ["", "Hey Jarvis", "turn the bedroom light on", "turn the kitchen light", "turn the kitchen light on now", "please turn the kitchen light on"] {
            assert_eq!(usual(text), None, "{text}");
        }
        assert_eq!(try_out("[please] what's on | show [me] [the] news", Strip::default(), "Whats on?").unwrap().0, "what's on");
    }

    #[test]
    fn words_can_be_replaced() {
        let of = |sentence, text| try_out(sentence, Strip::default(), text).unwrap();
        assert_eq!(of("(switch it on):go{do:start} now:", "switch it on now"), ("go".into(), json!({"do": "start"})));
        assert_eq!(of("(living room):(the lounge){room} :please", "living room"), ("the lounge please".into(), json!({"room": "the lounge"})));
        assert_eq!(of("make it ((very){how} warm){what} [quickly{fast:yes}]", "make it very warm"), ("make it very warm".into(), json!({"how": "very", "what": "very warm"})));
        assert_eq!(of("make it [warm]{what}", "make it"), ("make it".into(), json!({})));
    }

    #[test]
    fn numbers_are_digits_or_words() {
        let of = |text| try_out("set it to (0..100,5){level} [percent]", Strip::default(), text).map(|(_, slots)| slots["level"].clone());
        for (text, level) in [("Set it to 50%.", 50), ("set it to fifty percent", 50), ("set it to twenty-five", 25), ("set it to one hundred", 100), ("set it to a hundred", 100), ("set it to zero", 0)] {
            assert_eq!(of(text), Some(json!(level)), "{text}");
        }
        for text in ["set it to 52", "set it to 105", "set it to 2.5", "set it to five ten", "set it to", "set it to hundred"] {
            assert_eq!(of(text), None, "{text}");
        }
        let value = |text: &str| number(&words(text));
        assert_eq!((value("-5"), value("minus five"), value("1,250"), value("2,5")), (Some(-5), Some(-5), Some(1250), None));
        assert_eq!((value("nine hundred and ninety nine thousand nine hundred and one"), value("twelve hundred"), value("ten five"), value("one hundred and")), (Some(999_901), None, None, None));
    }

    #[test]
    fn anything_is_kept_as_it_was_said() {
        let of = |strip, text| try_out("add *{item} to [my] list", strip, text).map(|(_, slots)| slots["item"].clone());
        assert_eq!(of(Strip::default(), "Add Ben & Jerry's to my list."), Some(json!("Ben & Jerry's")));
        assert_eq!(of(Strip::default(), "Add the milk to list"), Some(json!("the milk")));
        assert_eq!(of(Strip::Usual(true), "Could you please add the milk and the eggs, please, to the list? Thanks."), Some(json!("milk and the eggs")));
        assert_eq!(of(Strip::default(), "add to list"), None);
        assert_eq!(try_out("(play *{a} | *{b} loud) now", Strip::default(), "play it loud now").unwrap().1, json!({"a": "it loud"}));
    }

    #[test]
    fn fillers_are_left_out_only_if_wanted() {
        let of = |strip, text| try_out("water the $plant{plant}", strip, text).map(|(text, _)| text);
        let words = |words: &[&str]| Strip::Words(words.iter().map(|word| (*word).to_owned()).collect());
        assert_eq!(of(Strip::default(), "please water the basil"), None);
        assert_eq!(of(Strip::Usual(true), "Um, can you please water the peppermint?"), None);
        assert_eq!(of(Strip::Usual(true), "Um, can you please water the, uh, pepper mint?"), Some("water the mint".into()));
        assert_eq!(of(words(&["right now", "please"]), "water the basil right now"), Some("water the basil".into()));
        assert_eq!(of(words(&["right now"]), "water the basil right"), None);
        assert_eq!(of(Strip::Usual(true), "can water the basil"), None);
    }

    #[test]
    fn rules_and_slots_are_shared() {
        let both = commands("# Two intents\n[Start]\nwhat = [the] $plant{plant}\nwater <what>\n\n[Stop]\n\\[please] stop watering <Start.what>\nstop $none", Strip::default());
        let command = hear(&both, "Please stop watering the pepper mint").unwrap();
        assert_eq!((command.intent.as_str(), &command.slots["plant"], command.heard.as_str()), ("Stop", &json!("mint"), "Please stop watering the pepper mint"));
        assert_eq!(hear(&both, "Water basil").unwrap().intent, "Start");
        assert_eq!(hear(&both, "stop"), None, "an empty slot fits nothing");
    }

    #[test]
    fn the_most_exact_sentence_wins() {
        let (loose, exact) = (commands("[Loose]\nplay *{what}", Strip::default()), commands("[Exact]\nplay *{what} radio\nplay the radio", Strip::Usual(true)));
        let (first, second) = ("a".to_owned(), "b".to_owned());
        let of = |text| find([(&first, &loose), (&second, &exact)], text, "").map(|(app, command)| (app, command.intent, command.slots.len()));
        assert_eq!(of("play the radio"), Some(("b".into(), "Exact".into(), 0)));
        assert_eq!(of("play jazz radio"), Some(("b".into(), "Exact".into(), 1)));
        assert_eq!(of("play jazz"), Some(("a".into(), "Loose".into(), 1)));
        assert_eq!(of("stop"), None);
    }

    #[test]
    fn mistakes_are_explained() {
        let nested = format!("[A]\n{}x{}", "(".repeat(5000), ")".repeat(5000));
        let bomb = format!("[A]\nr0 = [x]\n{}\ngo <r20>", (1..=20).map(|index| format!("r{index} = <r{0}> <r{0}>", index - 1)).collect::<Vec<_>>().join("\n"));
        let empty_bomb = bomb.replace("[x]", "");
        for (text, error) in [
            ("water it", "Line 1: a name"),
            ("[A]\n\nwater (it", "Line 3: \")\" is missing"),
            ("[A]\nwater it)", "\")\" has no beginning"),
            ("[A]\nwater {it}", "without a space"),
            ("[A]\nwater it{two words}", "name of a tag"),
            ("[A]\nwater $trees", "no slot \"$trees\""),
            ("[A]\nwater <trees>", "no rule \"trees\""),
            ("[A]\nr = a <r>\nwater <r>", "contains itself"),
            ("[A]\nr = a\nr = b", "two rules"),
            ("[A]\nset 9..1", "not a range"),
            ("[A]\nset x!upper", "no converters"),
            ("[A]\n*{all}", "at least one word"),
            ("[A]\n[please] [now]", "at least one word"),
            (&nested, "too many brackets"),
            (&bomb, "more than 10000 parts"),
            (&empty_bomb, "more than 10000 parts"),
        ] {
            let found = Commands::new(text, &BTreeMap::new(), &Strip::default()).err().unwrap_or_else(|| panic!("{error}: accepted"));
            assert!(found.contains(error), "{error}: {found}");
        }
    }
}

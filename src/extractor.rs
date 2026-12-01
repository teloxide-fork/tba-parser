use crate::util::{ElementRefExt, StrExt};
use scraper::{ElementRef, Html, Selector};
use std::convert::TryInto;

// Deliberately much lower than the count in any recent Bot API release.
const MIN_METHODS: usize = 20;
const MIN_OBJECTS: usize = 20;

#[derive(Debug, thiserror::Error)]
pub enum ExtractorError {
    #[error("Missing or out-of-order document section #{0}")]
    MissingSection(&'static str),
    #[error("No version string found in document")]
    NoVersion,
    #[error("Incomplete schema: found {methods} methods and {objects} objects (need at least {MIN_METHODS} and {MIN_OBJECTS}, respectively)")]
    Incomplete { methods: usize, objects: usize },
    #[error("{name}: table row {row} has {actual} cells, expected {expected}")]
    InvalidRow {
        name: String,
        row: usize,
        actual: usize,
        expected: usize,
    },
    #[error("{0}: table has no data rows")]
    EmptyTable(String),
}

pub struct Extractor {
    doc: Html,
}

impl Extractor {
    pub fn from_str(s: &str) -> Self {
        Self {
            doc: Html::parse_document(s),
        }
    }

    pub fn extract(&self) -> Result<Extracted<'_>, ExtractorError> {
        let mut recent_changes = None;
        let mut version = None;
        let mut objects = Vec::new();
        let mut methods = Vec::new();

        let h3 = Selector::parse("h3").unwrap();
        let h4 = Selector::parse("h4").unwrap();
        let table = Selector::parse("table").unwrap();
        let p = Selector::parse("p").unwrap();
        let ul = Selector::parse("ul").unwrap();
        let li = Selector::parse("li").unwrap();
        let any = Selector::parse("h3, h4, p, table, ul").unwrap();
        let sections = [
            "recent-changes",
            "getting-updates",
            "available-types",
            "available-methods",
        ];
        let anchors = sections.map(heading_anchor);
        let mut next_section = 0;

        let mut state = State::SearchRecentChanges;
        let mut select_any = self.doc.select(&any).peekable();
        while let Some(elem) = select_any.next() {
            if h3.matches(&elem) {
                if matches!(state, State::GetRecentChange | State::GetVersion) {
                    return Err(ExtractorError::NoVersion);
                }
                if let Some(anchor) = anchors.get(next_section) {
                    if elem.select(anchor).next().is_some() {
                        state = match next_section {
                            0 => State::GetRecentChange,
                            1 => State::GetName,
                            _ => state,
                        };
                        next_section += 1;
                    }
                }
                continue;
            }
            let new_state = match state {
                State::GetRecentChange if h4.matches(&elem) => {
                    recent_changes = Some(elem.plain_text());
                    State::GetVersion
                }
                State::GetVersion if p.matches(&elem) => {
                    version = Some(elem);
                    State::SearchGettingUpdates
                }
                State::GetName if h4.matches(&elem) => {
                    let name = elem.plain_text();
                    // get rid of elements like `Formatting options`, `Sending files` that are not objects or methods
                    if name.is_empty() || name.chars().any(char::is_whitespace) {
                        State::GetName
                    } else if select_any.peek().matches(&table) {
                        let description = RawDescription::default();
                        if name.as_str().is_first_letter_lowercase() {
                            State::GetMethodFields {
                                name: elem,
                                description,
                            }
                        } else {
                            State::GetObjectFields {
                                name: elem,
                                description,
                            }
                        }
                    } else {
                        State::GetDescription {
                            name: elem,
                            description: RawDescription::default(),
                        }
                    }
                }
                State::GetDescription {
                    name,
                    mut description,
                } if p.matches(&elem) || ul.matches(&elem) => {
                    description.push(elem);

                    let has_p = select_any.peek().matches(&p);
                    let is_method = name.plain_text().is_first_letter_lowercase();
                    let has_table = select_any.peek().matches(&table);
                    let has_ul = select_any.peek().matches(&ul);

                    if has_p || (has_ul && is_method) {
                        State::GetDescription { name, description }
                    } else {
                        if has_ul && !is_method {
                            let ul_elem = select_any.peek().cloned().unwrap();
                            description.push(ul_elem);
                        }

                        match (is_method, has_table, has_ul) {
                            (true, true, false) => State::GetMethodFields { name, description },
                            (false, true, false) => State::GetObjectFields { name, description },
                            (false, false, true) => State::GetObjectElements { name, description },
                            (true, false, false) => {
                                methods.push(RawMethod {
                                    name,
                                    description,
                                    args: vec![],
                                });
                                State::GetName
                            }
                            (false, false, false) => {
                                objects.push(RawObject {
                                    name,
                                    description,
                                    data: RawObjectData::Fields(vec![]),
                                });
                                State::GetName
                            }
                            _ => unreachable!(),
                        }
                    }
                }
                State::GetObjectFields { name, description } if table.matches(&elem) => {
                    objects.push(RawObject {
                        name,
                        description,
                        data: RawObjectData::Fields(extract_fields(name, elem)?),
                    });

                    State::GetName
                }
                State::GetMethodFields { name, description } if table.matches(&elem) => {
                    methods.push(RawMethod {
                        name,
                        description,
                        args: extract_args(name, elem)?,
                    });

                    State::GetName
                }
                State::GetObjectElements { name, description } if ul.matches(&elem) => {
                    let elements = extract_elements(&li, elem);
                    objects.push(RawObject {
                        name,
                        description,
                        data: RawObjectData::Elements(elements),
                    });
                    State::GetName
                }
                x => x,
            };
            state = new_state;
        }

        if let Some(anchor) = sections.get(next_section) {
            return Err(ExtractorError::MissingSection(anchor));
        }
        let recent_changes = recent_changes.ok_or(ExtractorError::NoVersion)?;
        let version = version.ok_or(ExtractorError::NoVersion)?;
        if methods.len() < MIN_METHODS || objects.len() < MIN_OBJECTS {
            return Err(ExtractorError::Incomplete {
                methods: methods.len(),
                objects: objects.len(),
            });
        }
        Ok(Extracted {
            recent_changes,
            version,
            methods,
            objects,
        })
    }
}

fn heading_anchor(anchor: &str) -> Selector {
    Selector::parse(&format!(r##"a[name="{anchor}"], a[href="#{anchor}"]"##)).unwrap()
}

fn extract_rows<'a, const N: usize>(
    name: ElementRef<'a>,
    table: ElementRef<'a>,
) -> Result<Vec<[ElementRef<'a>; N]>, ExtractorError> {
    let tr = Selector::parse(":scope > tr, :scope > :is(thead, tbody, tfoot) > tr").unwrap();
    let mut rows = Vec::new();
    for (index, row) in table.select(&tr).enumerate() {
        let cells: Vec<_> = row.child_elements().collect();
        // Telegram documents the column names in an all-<th> header row.
        if index == 0 && !cells.is_empty() && cells.iter().all(|cell| cell.value().name() == "th") {
            continue;
        }
        let actual = cells
            .iter()
            .filter(|cell| cell.value().name() == "td")
            .count();
        if actual != N || actual != cells.len() {
            return Err(ExtractorError::InvalidRow {
                name: name.plain_text(),
                row: index + 1,
                expected: N,
                actual,
            });
        }
        rows.push(cells.try_into().expect("validated table row width"));
    }
    if rows.is_empty() {
        return Err(ExtractorError::EmptyTable(name.plain_text()));
    }
    Ok(rows)
}

fn extract_fields<'a>(
    name: ElementRef<'a>,
    table: ElementRef<'a>,
) -> Result<Vec<RawField<'a>>, ExtractorError> {
    Ok(extract_rows(name, table)?
        .into_iter()
        .map(|[name, kind, description]| RawField {
            name: name.plain_text(),
            kind: kind.plain_text(),
            description,
        })
        .collect())
}

fn extract_args<'a>(
    name: ElementRef<'a>,
    table: ElementRef<'a>,
) -> Result<Vec<RawArgument<'a>>, ExtractorError> {
    Ok(extract_rows(name, table)?
        .into_iter()
        .map(|[name, kind, required, description]| RawArgument {
            name: name.plain_text(),
            kind: kind.plain_text(),
            required: required.plain_text(),
            description,
        })
        .collect())
}

fn extract_elements<'a>(li: &Selector, elem: ElementRef<'a>) -> Vec<ElementRef<'a>> {
    elem.select(li).collect()
}

pub struct Extracted<'a> {
    pub recent_changes: String,
    pub version: ElementRef<'a>,
    pub methods: Vec<RawMethod<'a>>,
    pub objects: Vec<RawObject<'a>>,
}

#[derive(Debug)]
enum State<'a> {
    SearchRecentChanges,
    GetRecentChange,
    GetVersion,
    SearchGettingUpdates,
    GetName,
    GetDescription {
        name: ElementRef<'a>,
        description: RawDescription<'a>,
    },
    GetObjectFields {
        name: ElementRef<'a>,
        description: RawDescription<'a>,
    },
    GetMethodFields {
        name: ElementRef<'a>,
        description: RawDescription<'a>,
    },
    GetObjectElements {
        name: ElementRef<'a>,
        description: RawDescription<'a>,
    },
}

#[derive(Debug, Default)]
pub struct RawDescription<'a>(pub Vec<ElementRef<'a>>);

impl<'a> RawDescription<'a> {
    fn push(&mut self, element: ElementRef<'a>) {
        self.0.push(element);
    }
}

pub struct RawMethod<'a> {
    pub name: ElementRef<'a>,
    pub description: RawDescription<'a>,
    pub args: Vec<RawArgument<'a>>,
}

pub struct RawArgument<'a> {
    pub name: String,
    pub kind: String,
    pub required: String,
    pub description: ElementRef<'a>,
}

pub struct RawObject<'a> {
    pub name: ElementRef<'a>,
    pub description: RawDescription<'a>,
    pub data: RawObjectData<'a>,
}

pub enum RawObjectData<'a> {
    Fields(Vec<RawField<'a>>),
    Elements(Vec<ElementRef<'a>>),
}

pub struct RawField<'a> {
    pub name: String,
    pub kind: String,
    pub description: ElementRef<'a>,
}

trait OptionExt {
    fn matches(&self, selector: &Selector) -> bool;
}

impl OptionExt for Option<&ElementRef<'_>> {
    fn matches(&self, selector: &Selector) -> bool {
        self.map(|elem| selector.matches(elem)).unwrap_or(false)
    }
}

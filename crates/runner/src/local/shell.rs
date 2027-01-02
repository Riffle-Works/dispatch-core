//! Reading a shell command strictly: the words of each simple command when
//! zsh, bash and sh all read it as written, and nothing when any of it could
//! mean something else (a variable, a pattern, a pipe, a subshell).

/// What joins a command to the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Then {
    /// `&&`.
    IfOk,
    /// `;`, `||`, a new line, or the end.
    Any,
}

/// One simple command.
#[derive(Debug, PartialEq, Eq)]
pub struct Simple {
    pub words: Vec<String>,
    pub then: Then,
}

/// Redirections that write no file.
const QUIET: &[&str] = &[
    "2>/dev/null",
    "2> /dev/null",
    "2>&1",
    ">/dev/null",
    "> /dev/null",
];

/// A heredoc's end, and whether its text is taken as written.
struct Heredoc<'a> {
    end: &'a str,
    literal: bool,
}

#[derive(Default)]
struct Reader<'a> {
    rest: &'a str,
    word: Option<String>,
    words: Vec<String>,
    out: Vec<Simple>,
    heredocs: Vec<Heredoc<'a>>,
}

/// The simple commands of `command`, or `None` when it is not plain.
pub fn read(command: &str) -> Option<Vec<Simple>> {
    let mut r = Reader {
        rest: command,
        ..Reader::default()
    };
    while !r.rest.is_empty() {
        r.step()?;
    }
    r.end_command(Then::Any);
    r.heredocs.is_empty().then_some(r.out)
}

impl<'a> Reader<'a> {
    fn eat(&mut self, prefix: &str) -> bool {
        let rest = self.rest.strip_prefix(prefix);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn push(&mut self, text: &str) {
        self.word.get_or_insert_default().push_str(text);
    }

    fn end_word(&mut self) {
        self.words.extend(self.word.take());
    }

    fn end_command(&mut self, then: Then) {
        self.end_word();
        if !self.words.is_empty() {
            let words = std::mem::take(&mut self.words);
            self.out.push(Simple { words, then });
        }
    }

    fn step(&mut self) -> Option<()> {
        if self.word.is_none() && self.quiet() {
            return Some(());
        }
        if self.eat("&&") {
            self.end_command(Then::IfOk);
        } else if self.eat("||") || self.eat(";") {
            self.end_command(Then::Any);
        } else if self.eat("\n") {
            self.end_command(Then::Any);
            for doc in std::mem::take(&mut self.heredocs) {
                self.body(&doc)?;
            }
        } else if self.eat("<<") {
            let doc = self.heredoc()?;
            self.heredocs.push(doc);
        } else if self.eat("'") {
            let (text, rest) = self.rest.split_once('\'')?;
            self.rest = rest;
            self.push(text);
        } else if self.eat("\"") {
            self.double_quoted()?;
        } else {
            let c = self.next_char()?;
            match c {
                ' ' | '\t' => self.end_word(),
                '\\' => {
                    let c = self.next_char().filter(|c| *c != '\n')?;
                    self.push(c.encode_utf8(&mut [0; 4]));
                }
                // zsh reads a leading `=name` as where the program is.
                '=' if self.word.is_none() => return None,
                c if c.is_alphanumeric() || "_-./,:@%+=".contains(c) => {
                    self.push(c.encode_utf8(&mut [0; 4]));
                }
                _ => return None,
            }
        }
        // Where a heredoc's text starts is unclear past a quoted new line.
        let unclear = !self.heredocs.is_empty()
            && (self.word.iter().chain(&self.words)).any(|w| w.contains('\n'));
        (!unclear).then_some(())
    }

    fn next_char(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    /// Skip a redirection that writes no file.
    fn quiet(&mut self) -> bool {
        let after = QUIET
            .iter()
            .filter_map(|q| self.rest.strip_prefix(q))
            .find(|after| after.is_empty() || after.starts_with([' ', '\t', '\n', ';']));
        self.rest = after.unwrap_or(self.rest);
        after.is_some()
    }

    /// A heredoc's end word, after its `<<`.
    fn heredoc(&mut self) -> Option<Heredoc<'a>> {
        if self.word.is_some() {
            return None;
        }
        self.rest = self.rest.trim_start_matches(' ');
        let quote = ["'", "\""].into_iter().find(|q| self.eat(q));
        let len = self
            .rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(self.rest.len());
        let (end, rest) = self.rest.split_at(len);
        self.rest = rest;
        let closed = quote.is_none_or(|q| self.eat(q));
        let over = self.rest.is_empty() || self.rest.starts_with([' ', '\t', '\n', ';', '&']);
        (!end.is_empty() && closed && over).then_some(Heredoc {
            end,
            literal: quote.is_some(),
        })
    }

    /// A heredoc's text, up to and with its end line.
    fn body(&mut self, doc: &Heredoc<'_>) -> Option<&'a str> {
        let all = self.rest;
        let mut len = 0;
        for line in all.split_inclusive('\n') {
            if line.trim_end_matches('\n') == doc.end {
                self.rest = &all[len + line.len()..];
                let text = &all[..len];
                let plain = doc.literal || !text.contains(['$', '`', '\\']);
                return plain.then_some(text);
            }
            // Some shells end the text at a line that only starts so.
            if line.starts_with(doc.end) {
                return None;
            }
            len += line.len();
        }
        None
    }

    /// The rest of a double-quoted text, after its opening quote.
    fn double_quoted(&mut self) -> Option<()> {
        self.push("");
        loop {
            if self.eat("$(cat <<") {
                self.cat()?;
                continue;
            }
            match self.next_char()? {
                '"' => return Some(()),
                '$' | '`' => return None,
                '\\' => match self.next_char()? {
                    c @ ('"' | '\\' | '$' | '`') => self.push(c.encode_utf8(&mut [0; 4])),
                    _ => return None,
                },
                c => self.push(c.encode_utf8(&mut [0; 4])),
            }
        }
    }

    /// `$(cat <<'EOF' … )`, how agents write a commit message. bash 3.2
    /// (macOS's `/bin/bash`) ends it at the first `)` in the text and reads
    /// the rest as shell, so text that would then do anything is refused.
    fn cat(&mut self) -> Option<()> {
        // Inside another heredoc's line, whose text comes first is unclear.
        if !self.heredocs.is_empty() {
            return None;
        }
        let word = self.word.take();
        let doc = self.heredoc()?;
        if !self.eat("\n") {
            return None;
        }
        let text = self.body(&doc)?;
        if text.contains(['"', '$', '`', '\\']) || text.matches('\'').count() % 2 == 1 {
            return None;
        }
        self.rest = self.rest.trim_start();
        self.word = word;
        self.push(text.trim_end_matches('\n'));
        self.eat(")").then_some(())
    }
}

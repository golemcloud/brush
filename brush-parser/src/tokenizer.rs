use std::borrow::Cow;
use std::sync::Arc;
use utf8_chars::BufReadCharsExt;

use crate::{SourcePosition, SourceSpan};

#[derive(Clone, Debug)]
pub(crate) enum TokenEndReason {
    /// End of input was reached.
    EndOfInput,
    /// An unescaped newline char was reached.
    UnescapedNewLine,
    /// The next char (not yet consumed) closes the nested expansion being tokenized. Never
    /// carries a token, so here-document bookkeeping can't hold it back.
    ExpansionClosingChar,
    /// A non-newline blank char was reached.
    NonNewLineBlank,
    /// A here-document's body is starting.
    HereDocumentBodyStart,
    /// A here-document's body was terminated.
    HereDocumentBodyEnd,
    /// A here-document's end tag was reached.
    HereDocumentEndTag,
    /// An operator was started.
    OperatorStart,
    /// An operator was terminated.
    OperatorEnd,
    /// Some other condition was reached.
    Other,
}

/// Compatibility alias for `SourceSpan`.
pub type TokenLocation = SourceSpan;

/// Represents a token extracted from a shell script.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "arbitrary", derive(arbitrary::Arbitrary))]
#[cfg_attr(
    any(test, feature = "serde"),
    derive(PartialEq, Eq, serde::Serialize, serde::Deserialize)
)]
pub enum Token {
    /// An operator token.
    Operator(String, SourceSpan),
    /// A word token.
    Word(String, SourceSpan),
}

impl Token {
    /// Returns the string value of the token.
    pub fn to_str(&self) -> &str {
        match self {
            Self::Operator(s, _) => s,
            Self::Word(s, _) => s,
        }
    }

    /// Returns the location of the token in the source script.
    pub const fn location(&self) -> &SourceSpan {
        match self {
            Self::Operator(_, l) => l,
            Self::Word(_, l) => l,
        }
    }
}

#[cfg(feature = "diagnostics")]
impl From<&Token> for miette::SourceSpan {
    fn from(token: &Token) -> Self {
        let start = token.location().start.as_ref();
        Self::new(start.into(), token.location().length())
    }
}

/// Encapsulates the result of tokenizing a shell script.
#[derive(Clone, Debug)]
pub(crate) struct TokenizeResult {
    /// Reason for tokenization ending.
    pub reason: TokenEndReason,
    /// The token that was extracted, if any.
    pub token: Option<Token>,
}

/// Represents an error that occurred during tokenization.
#[derive(thiserror::Error, Debug)]
pub enum TokenizerError {
    /// An unterminated escape sequence was encountered at the end of the input stream.
    #[error("unterminated escape sequence")]
    UnterminatedEscapeSequence,

    /// An unterminated single-quoted substring was encountered at the end of the input stream.
    #[error("unterminated single quote at {0}")]
    UnterminatedSingleQuote(SourcePosition),

    /// An unterminated ANSI C-quoted substring was encountered at the end of the input stream.
    #[error("unterminated ANSI C quote at {0}")]
    UnterminatedAnsiCQuote(SourcePosition),

    /// An unterminated double-quoted substring was encountered at the end of the input stream.
    #[error("unterminated double quote at {0}")]
    UnterminatedDoubleQuote(SourcePosition),

    /// An unterminated back-quoted substring was encountered at the end of the input stream.
    #[error("unterminated backquote near {0}")]
    UnterminatedBackquote(SourcePosition),

    /// An unterminated extended glob (extglob) pattern was encountered at the end of the input
    /// stream.
    #[error("unterminated extglob near {0}")]
    UnterminatedExtendedGlob(SourcePosition),

    /// An unterminated variable expression was encountered at the end of the input stream; it
    /// began at the given position.
    #[error("unterminated variable expression")]
    UnterminatedVariable(SourcePosition),

    /// An unterminated command substitiion was encountered at the end of the input stream.
    #[error("unterminated command substitution")]
    UnterminatedCommandSubstitution,

    /// An unterminated arithmetic or other expansion was encountered at the end of the input
    /// stream; it wanted the given closing character.
    #[error("unterminated expansion")]
    UnterminatedExpansion(char),

    /// An unterminated arithmetic expansion (`$((` or `$[`) was encountered at the end of the
    /// input stream; it wanted the given closing character, and began at the given position.
    #[error("unterminated arithmetic expansion")]
    UnterminatedArithmetic(char, SourcePosition),

    /// An error occurred decoding UTF-8 characters in the input stream.
    #[error("failed to decode UTF-8 characters")]
    FailedDecoding,

    /// A here-document body was due with no here tag recorded for it. This reflects an
    /// inconsistency in the tokenizer's own state, not a problem with the input.
    #[error("missing here tag for here document body")]
    MissingHereTagForDocumentBody,

    /// A here-document operator (`<<` or `<<-`) was followed by an operator (e.g., a newline,
    /// `;` or `)`) where its tag belongs; the string is that operator.
    #[error("missing here-document tag before {0:?}")]
    MissingHereTag(String),

    /// The input ended after a here-document operator (`<<` or `<<-`) and before its tag, but
    /// not right at the operator (e.g., after blanks or a line continuation following it). Input
    /// ending right at the operator tokenizes, leaving the parser to report its end. Unlike
    /// [`TokenizerError::MissingHereTag`], more input could still supply the tag.
    #[error("missing here-document tag at end of input")]
    MissingHereTagAtEndOfInput,

    /// An unterminated here document sequence was encountered at the end of the input stream.
    #[error(
        "unterminated here document; tag(s) {} declared at {}",
        .0.iter().map(|d| std::format!("`{}`", d.tag)).collect::<Vec<_>>().join(", "),
        .0.iter().map(|d| d.position.to_string()).collect::<Vec<_>>().join(", ")
    )]
    UnterminatedHereDocuments(Vec<UnterminatedHereDocument>),

    /// Expansions delimited by brackets (`$(...)`, `$((...))`, `$[...]` and `${...}`) and
    /// process substitutions were nested in one another more deeply than the tokenizer supports
    /// (see [`MAX_EXPANSION_NESTING`]).
    #[error("maximum nesting level exceeded: deeper nesting is unsupported in bash-tool")]
    ExpansionNestingTooDeep,

    /// An I/O error occurred while reading from the input stream.
    #[error("failed to read input")]
    ReadError(#[from] std::io::Error),

    /// Parsing the input would take more memory than the embedder allows (see
    /// [`set_parse_budget`]): the tokens and characters read when it stopped.
    #[error("input too large to parse")]
    TooLarge {
        /// The tokens read.
        tokens: usize,
        /// The characters read.
        chars: usize,
    },
}

/// What a parse may hold, as the embedder sets it with [`set_parse_budget`].
static PARSE_BUDGET: std::sync::OnceLock<fn(usize, usize) -> bool> = std::sync::OnceLock::new();

/// Characters read between checks of the parse budget.
const CHARS_PER_BUDGET_CHECK: usize = 4096;

/// Sets the memory a parse keeps to.
///
/// `fits(tokens, chars)` says whether a parse that has read so many tokens from so many characters
/// can hold its syntax tree; one that cannot fails with [`TokenizerError::TooLarge`]. Only the first
/// call has an effect.
pub fn set_parse_budget(fits: fn(usize, usize) -> bool) {
    let _ = PARSE_BUDGET.set(fits);
}

/// A here-document that the input ended in before its delimiter.
#[derive(Clone, Debug)]
pub struct UnterminatedHereDocument {
    /// Its tag, as written (`'EOF'`).
    pub tag: String,
    /// The delimiter it wants: its tag without quoting.
    pub delimiter: String,
    /// Where its tag is.
    pub position: SourcePosition,
    /// The line read last before its body began, which bash names in its warning: the line
    /// that ends its command for the first here-document there, otherwise the line the previous
    /// here-document ended on, or the last line when the input ended first.
    pub line: usize,
}

impl TokenizerError {
    /// Returns true if the error represents an error that could possibly be due
    /// to an incomplete input stream.
    pub const fn is_incomplete(&self) -> bool {
        matches!(
            self,
            Self::UnterminatedEscapeSequence
                | Self::UnterminatedAnsiCQuote(..)
                | Self::UnterminatedSingleQuote(..)
                | Self::UnterminatedDoubleQuote(..)
                | Self::UnterminatedBackquote(..)
                | Self::UnterminatedCommandSubstitution
                | Self::UnterminatedExpansion(_)
                | Self::UnterminatedArithmetic(..)
                | Self::UnterminatedVariable(..)
                | Self::UnterminatedExtendedGlob(..)
                | Self::UnterminatedHereDocuments(..)
                | Self::MissingHereTagAtEndOfInput
        )
    }
}

/// Encapsulates a sequence of tokens.
#[derive(Debug)]
#[expect(
    clippy::struct_field_names,
    reason = "`tokens` names the sequence the type encapsulates"
)]
pub(crate) struct Tokens<'a> {
    /// Sequence of tokens.
    pub tokens: &'a [Token],
    /// The text the tokens were read from, when known.
    pub source: Option<&'a str>,
    /// The byte offset in `source` of each character the tokens' locations count, then the
    /// length of `source`, built when first needed; `None` when `source` is unknown or ASCII,
    /// where the two agree.
    char_starts: std::cell::OnceCell<Option<Vec<usize>>>,
    /// The options the tokens were read with, to read the source again.
    pub options: TokenizerOptions,
}

impl<'a> Tokens<'a> {
    pub const fn new(
        tokens: &'a [Token],
        source: Option<&'a str>,
        options: TokenizerOptions,
    ) -> Self {
        Self {
            tokens,
            source,
            char_starts: std::cell::OnceCell::new(),
            options,
        }
    }

    /// The byte offset in the source of the character at `index`.
    pub fn byte_offset(&self, index: usize) -> Option<usize> {
        let char_starts = self.char_starts.get_or_init(|| match self.source {
            Some(text) if !text.is_ascii() => Some(
                text.char_indices()
                    .map(|(offset, _)| offset)
                    .chain(std::iter::once(text.len()))
                    .collect(),
            ),
            _ => None,
        });
        match char_starts {
            None => Some(index),
            Some(char_starts) => char_starts.get(index).copied(),
        }
    }
}

#[derive(Clone, Debug)]
enum QuoteMode {
    None,
    AnsiC(SourcePosition),
    Single(SourcePosition),
    Double(SourcePosition),
}

#[derive(Clone, Debug, Default)]
enum HereState {
    /// In this state, we are not currently tracking any here-documents.
    #[default]
    None,
    /// In this state, a here-document operator is being delimited, and the next token will be
    /// its tag.
    NextTokenIsHereTag { remove_tabs: bool },
    /// In this state, the operator has been read, and the token now being read (once it ends)
    /// will be its tag.
    CurrentTokenIsHereTag {
        remove_tabs: bool,
        operator_token_result: TokenizeResult,
    },
    /// In this state, we expect that the *next line* will be the body of
    /// a here-document.
    NextLineIsHereDoc,
    /// In this state, we are in the set of lines that comprise 1 or more
    /// consecutive here-document bodies.
    InHereDocs,
}

impl HereState {
    /// Returns true if a here-document operator has been read but its tag hasn't (yet).
    const fn awaiting_tag(&self) -> bool {
        matches!(
            self,
            Self::NextTokenIsHereTag { .. } | Self::CurrentTokenIsHereTag { .. }
        )
    }
}

#[derive(Clone, Debug)]
struct HereTag {
    tag: String,
    tag_was_escaped_or_quoted: bool,
    remove_tabs: bool,
    position: SourcePosition,
    tokens: Vec<TokenizeResult>,
    pending_tokens_after: Vec<TokenizeResult>,
}

#[derive(Clone, Debug)]
struct CrossTokenParseState {
    /// Cursor within the overall token stream; used for error reporting.
    cursor: SourcePosition,
    /// Tokens already tokenized that should be used first to serve requests for tokens.
    queued_tokens: Vec<TokenizeResult>,
    /// State of the expansion frame being tokenized; see [`ExpansionFrame`].
    frame: ExpansionFrame,
    /// Does a `-` follow a `>&` or `<&` just read? Bash reads it as a word of its own (closing
    /// the descriptor), so `>&-1` is `>&-` followed by the word `1`.
    dash_follows_duplication: bool,
}

/// An expansion delimited by brackets, whose contents are tokenized recursively (as a
/// [`ExpansionFrame`] of their own) while it's consumed as part of a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NestedExpansion {
    /// `$(...)`
    CommandSubstitution,
    /// `$((...))`
    ArithmeticExpansion,
    /// `$[...]`
    LegacyArithmeticExpansion,
    /// `${...}`
    ParameterExpansion,
    /// `${ command; }` and `${| command; }` (bash 5.3), which hold a command read like the one
    /// in `$(...)`.
    FunctionSubstitution,
}

impl NestedExpansion {
    /// Returns the character that closes the expansion.
    const fn closing_char(self) -> char {
        match self {
            Self::CommandSubstitution | Self::ArithmeticExpansion => ')',
            Self::LegacyArithmeticExpansion => ']',
            Self::ParameterExpansion | Self::FunctionSubstitution => '}',
        }
    }

    /// Returns whether the expansion's contents are arithmetic, where `<<` is a shift.
    const fn is_arithmetic(self) -> bool {
        matches!(
            self,
            Self::ArithmeticExpansion | Self::LegacyArithmeticExpansion
        )
    }

    /// Returns the character that, in the expansion's contents, pairs with its closing char:
    /// the `(` of `$( (a) )`, the `[` of `$[ a[1] ]`, or the `{` of a brace group in
    /// `${ { a; }; }`. Bash doesn't pair braces in `${...}`.
    const fn opening_char(self) -> Option<char> {
        match self {
            Self::CommandSubstitution | Self::ArithmeticExpansion => Some('('),
            Self::LegacyArithmeticExpansion => Some('['),
            Self::FunctionSubstitution => Some('{'),
            Self::ParameterExpansion => None,
        }
    }

    /// Returns how many closing chars end the expansion, counting from just after its
    /// opening: two for `$((`, whose opening leaves two parens open, and one otherwise.
    const fn closers_after_opening(self) -> usize {
        match self {
            Self::ArithmeticExpansion => 2,
            _ => 1,
        }
    }

    /// Returns the error for input that ends before the expansion is closed; `start` is where
    /// its contents began. Bash names the line a parameter or arithmetic expansion left open
    /// began on.
    const fn unterminated_error(self, start: SourcePosition) -> TokenizerError {
        match self {
            Self::ParameterExpansion => TokenizerError::UnterminatedVariable(start),
            Self::ArithmeticExpansion | Self::LegacyArithmeticExpansion => {
                TokenizerError::UnterminatedArithmetic(self.closing_char(), start)
            }
            Self::CommandSubstitution | Self::FunctionSubstitution => {
                TokenizerError::UnterminatedExpansion(self.closing_char())
            }
        }
    }
}

/// Tokenizer state belonging to one frame of the stack of nested expansions being tokenized;
/// the bottom frame is the top level of the input, outside any expansion. Consuming a nested
/// expansion pushes a fresh frame for its contents and pops it at the expansion's end, as
/// bash saves and restores its parser state around a command substitution. The stack is the
/// recursion itself: each enclosing frame is held by the call consuming the expansion nested
/// in it.
#[derive(Clone, Debug, Default)]
struct ExpansionFrame {
    /// The expansion whose contents this frame is, if any (none at the bottom).
    expansion: Option<NestedExpansion>,
    /// How many frames enclose this one; see [`MAX_EXPANSION_NESTING`].
    depth: u32,
    /// Current state of parsing here-documents.
    here_state: HereState,
    /// Ordered queue of here tags for which we're still looking for matching here-document bodies.
    current_here_tags: Vec<HereTag>,
    /// How many closing chars (see [`NestedExpansion::closing_char`]) the expansion needs
    /// before it ends. Its contents may use the closing char too, paired with an opener of
    /// their own (see [`NestedExpansion::opening_char`]); each opener read needs one more.
    closers_needed: usize,
    /// How many parens of the `((...))` command being read are still open, if any (zero
    /// outside one). Within one, `<<` is a shift rather than a here-document operator. (In an
    /// arithmetic expansion's contents, `<<` is always a shift; see
    /// [`NestedExpansion::is_arithmetic`].)
    arithmetic_command_parens: usize,
    /// Is the next word in a command's first words, where it can be an assignment? Tracked at
    /// the top level only.
    command_position: bool,
    /// Are we in the parentheses of a compound array assignment (`a=(...)`)? Tracked at the
    /// top level only.
    compound_assignment: bool,
    /// The line read last before the body of the here-document being read began.
    here_body_after_line: usize,
    /// Where the tokens of the `case` commands open in a command substitution are, so that the
    /// `)` ending a pattern is not taken for the one closing it (bash reads the substitution as
    /// a command); none in other frames.
    cases: Option<CaseTracker>,
}

impl ExpansionFrame {
    /// Notes that `c` was read unquoted from the frame's own contents (not from anything
    /// nested in them), keeping count of the closing chars the expansion needs: an opener
    /// needs one more, and a closing char that doesn't end the expansion closes an opener.
    fn note_unquoted_char(&mut self, c: char) {
        let Some(expansion) = self.expansion else {
            return;
        };
        if self.ends_case_pattern(c) {
            // It closes no opener.
            return;
        }
        if expansion.opening_char() == Some(c) {
            self.closers_needed += 1;
        } else if expansion.closing_char() == c {
            // A closing char that ends the expansion is taken as such before it's read as
            // contents, so it never gets here.
            debug_assert!(self.closers_needed > 1, "read the expansion's closing char");
            self.closers_needed -= 1;
        }
    }

    /// Whether `c`, read unquoted from the frame's own contents, is the `)` ending a `case`
    /// pattern that has no opening `(` of its own (one with it is closed like any other).
    fn ends_case_pattern(&self, c: char) -> bool {
        c == ')'
            && self
                .cases
                .as_ref()
                .is_some_and(CaseTracker::in_unparenthesized_pattern)
    }
}

/// Options controlling how the tokenizer operates.
#[derive(Clone, Debug, Hash, Eq, PartialEq)]
pub struct TokenizerOptions {
    /// Whether or not to enable extended globbing patterns (extglob).
    pub enable_extended_globbing: bool,
    /// Whether or not to operate in POSIX compliance mode.
    pub posix_mode: bool,
    /// Whether or not we're running in SH emulation mode.
    pub sh_mode: bool,
}

impl Default for TokenizerOptions {
    fn default() -> Self {
        Self {
            enable_extended_globbing: true,
            posix_mode: false,
            sh_mode: false,
        }
    }
}

/// Maximum depth of nested expansions (see [`NestedExpansion`]) the tokenizer will descend
/// into, so deeply nested input can't overflow the stack while it's tokenized. The word parser,
/// which reads them again, takes no deeper nesting either.
///
/// This bounds only the tokenizer's own recursion. Words keep their nesting, so later passes
/// over them (e.g., expanding them) recurse as deeply, with stack frames of their own that may
/// be far larger (in an unoptimized build, over 100 KiB per level of `${...}` expansion).
pub(crate) const MAX_EXPANSION_NESTING: u32 = 128;

/// A tokenizer for shell scripts.
pub(crate) struct Tokenizer<'a, R: ?Sized + std::io::BufRead> {
    char_reader: std::iter::Peekable<utf8_chars::Chars<'a, R>>,
    /// Chars read ahead and put back, to be read again before any further input; see
    /// [`Tokenizer::read_here_doc_bodies_left_pending`].
    unread: Option<UnreadChars>,
    /// Whether to read the bodies of here-documents left pending when a nested expansion ends;
    /// see [`Tokenizer::read_here_doc_bodies_left_pending`]. [`command_substitution_body`]
    /// doesn't: it wants only the text before the `)`, and the bodies follow it.
    read_bodies_left_pending: bool,
    /// A character read and put back (see `peek_second_char`), to be read again first.
    put_back: Option<char>,
    /// The text read so far.
    text: String,
    cross_state: CrossTokenParseState,
    options: TokenizerOptions,
    /// The tokens and characters read so far, for the parse budget.
    tokens_read: usize,
    chars_read: usize,
}

/// Chars read ahead of the tokenizer and put back.
struct UnreadChars {
    /// The chars, in reverse order (the next to be read last).
    chars: Vec<char>,
    /// Where the cursor resumes once they've all been read again: where it was after reading
    /// ahead, not where it would be after the chars themselves.
    resume_at: SourcePosition,
}

/// Encapsulates the current token parsing state.
#[derive(Clone, Debug)]
struct TokenParseState {
    pub start_position: SourcePosition,
    pub token_so_far: String,
    pub token_is_operator: bool,
    pub in_escape: bool,
    pub quote_mode: QuoteMode,
}

impl TokenParseState {
    pub fn new(start_position: &SourcePosition) -> Self {
        Self {
            start_position: start_position.to_owned(),
            token_so_far: String::new(),
            token_is_operator: false,
            in_escape: false,
            quote_mode: QuoteMode::None,
        }
    }

    pub fn pop(&mut self, end_position: &SourcePosition) -> Token {
        let end = Arc::new(end_position.to_owned());
        let token_location = SourceSpan {
            start: Arc::new(std::mem::take(&mut self.start_position)),
            end,
        };

        let token = if std::mem::take(&mut self.token_is_operator) {
            Token::Operator(std::mem::take(&mut self.token_so_far), token_location)
        } else {
            Token::Word(std::mem::take(&mut self.token_so_far), token_location)
        };

        end_position.clone_into(&mut self.start_position);
        self.in_escape = false;
        self.quote_mode = QuoteMode::None;

        token
    }

    pub const fn started_token(&self) -> bool {
        !self.token_so_far.is_empty()
    }

    /// Returns true if the token so far consists only of blanks.
    ///
    /// This can only happen when tokenizing with `include_space`, where blanks are accumulated
    /// into the token so that the original text of a nested expansion can be reproduced. Such
    /// blanks are not a word, so a `#` following them still begins a comment.
    pub fn only_blanks_so_far(&self) -> bool {
        !self.token_so_far.is_empty() && self.token_so_far.chars().all(is_blank)
    }

    pub fn append_char(&mut self, c: char) {
        self.token_so_far.push(c);
    }

    pub fn append_str(&mut self, s: &str) {
        self.token_so_far.push_str(s);
    }

    pub const fn unquoted(&self) -> bool {
        !self.in_escape && matches!(self.quote_mode, QuoteMode::None)
    }

    pub fn current_token(&self) -> &str {
        &self.token_so_far
    }

    pub fn is_specific_operator(&self, operator: &str) -> bool {
        self.token_is_operator && self.current_token() == operator
    }

    pub const fn in_operator(&self) -> bool {
        self.token_is_operator
    }

    fn is_newline(&self) -> bool {
        self.token_so_far == "\n"
    }

    fn replace_with_here_doc(&mut self, s: String) {
        self.token_so_far = s;
    }

    #[allow(clippy::too_many_lines)]
    pub fn delimit_current_token(
        &mut self,
        reason: TokenEndReason,
        cross_token_state: &mut CrossTokenParseState,
    ) -> Result<Option<TokenizeResult>, TokenizerError> {
        // If we don't have anything in the token, then don't yield an empty string token
        // *unless* it's the body of a here document.
        if !self.started_token() && !matches!(reason, TokenEndReason::HereDocumentBodyEnd) {
            return Ok(Some(TokenizeResult {
                reason,
                token: None,
            }));
        }

        let current_here_state = std::mem::take(&mut cross_token_state.frame.here_state);
        if !matches!(current_here_state, HereState::InHereDocs) {
            cross_token_state.frame.command_position = starts_command_words(
                self.current_token(),
                self.token_is_operator,
                cross_token_state.frame.command_position,
            );
        }
        match current_here_state {
            HereState::NextTokenIsHereTag { remove_tabs } => {
                // Don't yield the operator as a token yet. We need to make sure we collect
                // up everything we need for all the here-documents with tags on this line.
                let operator_token_result = TokenizeResult {
                    reason,
                    token: Some(self.pop(&cross_token_state.cursor)),
                };

                cross_token_state.frame.here_state = HereState::CurrentTokenIsHereTag {
                    remove_tabs,
                    operator_token_result,
                };

                return Ok(None);
            }
            HereState::CurrentTokenIsHereTag {
                remove_tabs,
                operator_token_result,
            } => {
                // A here tag must be a word; an operator in its place (e.g., a newline, `;`
                // or `)`) means it's missing.
                if self.token_is_operator {
                    return Err(TokenizerError::MissingHereTag(
                        self.current_token().to_owned(),
                    ));
                }

                // Inside a nested expansion, where blanks are kept, blanks between the
                // operator and the tag may be delimited as a token of their own (e.g., the
                // first of the two blanks in `$(cat <<  EOF)`). They're not the tag; skip
                // them and keep waiting for it.
                if self.only_blanks_so_far() {
                    self.pop(&cross_token_state.cursor);
                    cross_token_state.frame.here_state = HereState::CurrentTokenIsHereTag {
                        remove_tabs,
                        operator_token_result,
                    };
                    return Ok(None);
                }

                cross_token_state.frame.here_state = HereState::NextLineIsHereDoc;

                // Include the trailing \n in the here tag so it's easier to check against. Kept
                // blanks may lead the token (e.g., `$(cat << EOF)`); strip only those, since
                // anything else (even a carriage return) is part of the tag.
                let tag = std::format!("{}\n", self.current_token().trim_start_matches(is_blank));
                let tag_was_escaped_or_quoted = tag.contains(is_quoting_char);

                let tag_token_result = TokenizeResult {
                    reason,
                    token: Some(self.pop(&cross_token_state.cursor)),
                };

                cross_token_state.frame.current_here_tags.push(HereTag {
                    tag,
                    tag_was_escaped_or_quoted,
                    remove_tabs,
                    position: cross_token_state.cursor.clone(),
                    tokens: vec![operator_token_result, tag_token_result],
                    pending_tokens_after: vec![],
                });

                return Ok(None);
            }
            HereState::NextLineIsHereDoc => {
                if self.is_newline() {
                    cross_token_state.frame.here_state = HereState::InHereDocs;
                    cross_token_state.frame.here_body_after_line =
                        last_line_read(&cross_token_state.cursor);
                } else {
                    cross_token_state.frame.here_state = HereState::NextLineIsHereDoc;
                }

                if let Some(last_here_tag) = cross_token_state.frame.current_here_tags.last_mut() {
                    let token = self.pop(&cross_token_state.cursor);
                    let result = TokenizeResult {
                        reason,
                        token: Some(token),
                    };

                    last_here_tag.pending_tokens_after.push(result);
                } else {
                    return Err(TokenizerError::MissingHereTagForDocumentBody);
                }

                return Ok(None);
            }
            HereState::InHereDocs => {
                // We hit the end of the current here-document.
                let completed_here_tag = cross_token_state.frame.current_here_tags.remove(0);

                // First queue the redirection operator and (start) here-tag.
                cross_token_state
                    .queued_tokens
                    .extend(completed_here_tag.tokens);

                // Leave a hint that we are about to start a here-document.
                cross_token_state.queued_tokens.push(TokenizeResult {
                    reason: TokenEndReason::HereDocumentBodyStart,
                    token: None,
                });

                // Then queue the body document we just finished.
                cross_token_state.queued_tokens.push(TokenizeResult {
                    reason,
                    token: Some(self.pop(&cross_token_state.cursor)),
                });

                // Then queue up the (end) here-tag.
                let end_tag = if completed_here_tag.tag_was_escaped_or_quoted {
                    unquote_str(&completed_here_tag.tag)
                } else {
                    completed_here_tag.tag
                };
                self.append_str(end_tag.trim_end_matches('\n'));
                cross_token_state.queued_tokens.push(TokenizeResult {
                    reason: TokenEndReason::HereDocumentEndTag,
                    token: Some(self.pop(&cross_token_state.cursor)),
                });

                // Now we're ready to queue up any tokens that came between the completed
                // here tag and the next here tag (or newline after it if it was the last).
                cross_token_state
                    .queued_tokens
                    .extend(completed_here_tag.pending_tokens_after);

                if cross_token_state.frame.current_here_tags.is_empty() {
                    cross_token_state.frame.here_state = HereState::None;
                } else {
                    cross_token_state.frame.here_state = HereState::InHereDocs;
                    cross_token_state.frame.here_body_after_line =
                        last_line_read(&cross_token_state.cursor);
                }

                return Ok(None);
            }
            HereState::None => (),
        }

        let token = self.pop(&cross_token_state.cursor);
        let result = TokenizeResult {
            reason,
            token: Some(token),
        };

        Ok(Some(result))
    }
}

/// Break the given input shell script string into tokens, returning the tokens.
///
/// # Arguments
///
/// * `input` - The shell script to tokenize.
pub fn tokenize_str(input: &str) -> Result<Vec<Token>, TokenizerError> {
    tokenize_str_with_options(input, &TokenizerOptions::default())
}

/// Break the given input shell script string into tokens, returning the tokens.
///
/// # Arguments
///
/// * `input` - The shell script to tokenize.
/// * `options` - Options controlling how the tokenizer operates.
pub fn tokenize_str_with_options(
    input: &str,
    options: &TokenizerOptions,
) -> Result<Vec<Token>, TokenizerError> {
    if input.len() > crate::parser::MAX_CACHED_TEXT_LEN {
        return uncached_tokenize_str(input, options);
    }
    uncached_tokenize_string(input, options)
}

#[cached::macros::cached(
    name = "TOKENIZE_CACHE",
    max_size = 64,
    key = "(String, TokenizerOptions)",
    convert = r#"{ (input.to_owned(), options.to_owned()) }"#
)]
fn uncached_tokenize_string(
    input: &str,
    options: &TokenizerOptions,
) -> Result<Vec<Token>, TokenizerError> {
    uncached_tokenize_str(input, options)
}

/// Break the given input shell script string into tokens, returning the tokens.
/// No caching is performed.
///
/// # Arguments
///
/// * `input` - The shell script to tokenize.
pub fn uncached_tokenize_str(
    input: &str,
    options: &TokenizerOptions,
) -> Result<Vec<Token>, TokenizerError> {
    let mut reader = std::io::BufReader::new(input.as_bytes());
    let mut tokenizer = crate::tokenizer::Tokenizer::new(&mut reader, options);

    let mut tokens = vec![];
    loop {
        match tokenizer.next_token()? {
            TokenizeResult {
                token: Some(token), ..
            } => tokens.push(token),
            TokenizeResult {
                reason: TokenEndReason::EndOfInput,
                ..
            } => break,
            _ => (),
        }
    }

    Ok(tokens)
}

/// Given the text following the `$(` that opens a command substitution, returns the
/// command's text up to (but not including) the `)` that closes it. The command is
/// tokenized to find that `)`, so quoting, nested expansions, and here-document bodies
/// are skipped over exactly as they are when tokenizing a full script.
///
/// # Errors
///
/// Returns an error if the closing `)` can't be found: either the input ends first
/// ([`TokenizerError::UnterminatedExpansion`]), or tokenizing the command fails before
/// reaching it (e.g., an unterminated quote or here-document). This is not a syntax
/// check of the command itself; it's parsed separately, when it is executed.
pub(crate) fn command_substitution_body<'a>(
    input: &'a str,
    options: &TokenizerOptions,
) -> Result<&'a str, TokenizerError> {
    expansion_body(input, options, NestedExpansion::CommandSubstitution)
}

/// How many bytes of `text` a command substitution takes whose `$(` came just before it, through
/// its closing `)`, as the tokenizer reads one: bash parses a here-document body's command
/// substitutions only when it expands the body, but finds where each ends the same way.
pub(crate) fn command_substitution_len(
    text: &str,
    options: &TokenizerOptions,
) -> Result<usize, TokenizerError> {
    command_substitution_body(text, options).map(|body| body.len() + ')'.len_utf8())
}

/// Given the text following the `${` (or `${|`) that opens a function substitution
/// (`${ command; }`), returns the command's text up to (but not including) the `}` that closes
/// it, found as for [`command_substitution_body`].
pub(crate) fn function_substitution_body<'a>(
    input: &'a str,
    options: &TokenizerOptions,
) -> Result<&'a str, TokenizerError> {
    expansion_body(input, options, NestedExpansion::FunctionSubstitution)
}

/// What the body of an expansion that starts with `$` holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExpansionBody {
    /// Commands, in `$(...)` and `${ command; }`.
    Commands,
    /// An arithmetic expression, in `$((...))` and `$[...]`.
    Arithmetic,
    /// A parameter expansion, in `${...}`.
    Parameter,
}

/// The expansion at the start of `text`, which starts with a `$`, as the tokenizer reads one:
/// what its body holds, and the byte offsets in `text` where its body starts and where the
/// expansion ends, past its closing character. `None` when the `$` starts no command
/// substitution, arithmetic expansion or parameter expansion.
pub(crate) fn dollar_expansion_extent(
    text: &str,
    options: &TokenizerOptions,
) -> Result<Option<(ExpansionBody, usize, usize)>, TokenizerError> {
    let Some(after) = text.strip_prefix('$') else {
        return Ok(None);
    };
    let (expansion, body_start) = if after.starts_with("((") {
        (NestedExpansion::ArithmeticExpansion, 3)
    } else if after.starts_with('(') {
        (NestedExpansion::CommandSubstitution, 2)
    } else if after.starts_with('[') {
        (NestedExpansion::LegacyArithmeticExpansion, 2)
    } else if after.starts_with("{ ")
        || after.starts_with("{\t")
        || after.starts_with("{\n")
        || after.starts_with("{|")
    {
        (NestedExpansion::FunctionSubstitution, 2)
    } else if after.starts_with('{') {
        (NestedExpansion::ParameterExpansion, 2)
    } else {
        return Ok(None);
    };
    let body = match expansion {
        NestedExpansion::ArithmeticExpansion | NestedExpansion::LegacyArithmeticExpansion => {
            ExpansionBody::Arithmetic
        }
        NestedExpansion::ParameterExpansion => ExpansionBody::Parameter,
        NestedExpansion::CommandSubstitution | NestedExpansion::FunctionSubstitution => {
            ExpansionBody::Commands
        }
    };
    let rest = text.get(body_start..).unwrap_or_default();
    let contents = expansion_body(rest, options, expansion)?;
    let end = body_start + contents.len() + expansion.closing_char().len_utf8();
    Ok(Some((body, body_start, end)))
}

/// Given the text following `$[`, returns the arithmetic expression before its closing `]`.
/// The tokenizer counts nested brackets without recursing and skips quoted brackets and
/// nested expansions. Arithmetic syntax is checked separately when the expression is evaluated.
pub(crate) fn legacy_arithmetic_expansion_body<'a>(
    input: &'a str,
    options: &TokenizerOptions,
) -> Result<&'a str, TokenizerError> {
    expansion_body(input, options, NestedExpansion::LegacyArithmeticExpansion)
}

fn expansion_body<'a>(
    input: &'a str,
    options: &TokenizerOptions,
    expansion: NestedExpansion,
) -> Result<&'a str, TokenizerError> {
    let mut reader = input.as_bytes();
    let mut tokenizer = Tokenizer::new(&mut reader, options);
    tokenizer.read_bodies_left_pending = false;

    // Consume tokens through the expansion's closing character. We don't need the token
    // text collected in `state`: it's a normalized rendering, not a slice of `input`.
    let mut state = TokenParseState::new(&tokenizer.cross_state.cursor);
    tokenizer.consume_nested_expansion(&mut state, expansion)?;

    // The cursor counts characters (not bytes) consumed, the last being the closing character;
    // convert the characters before it to a byte length.
    let body_len = input
        .chars()
        .take(tokenizer.cross_state.cursor.index - 1)
        .map(char::len_utf8)
        .sum();
    Ok(input.split_at(body_len).0)
}

impl<'a, R: ?Sized + std::io::BufRead> Tokenizer<'a, R> {
    pub fn new(reader: &'a mut R, options: &TokenizerOptions) -> Self {
        Tokenizer {
            options: options.clone(),
            char_reader: reader.chars().peekable(),
            unread: None,
            read_bodies_left_pending: true,
            put_back: None,
            text: String::new(),
            cross_state: CrossTokenParseState {
                cursor: SourcePosition {
                    index: 0,
                    line: 1,
                    column: 1,
                },
                queued_tokens: vec![],
                frame: ExpansionFrame {
                    command_position: true,
                    ..ExpansionFrame::default()
                },
                dash_follows_duplication: false,
            },
            tokens_read: 0,
            chars_read: 0,
        }
    }

    #[expect(clippy::unnecessary_wraps)]
    pub fn current_location(&self) -> Option<SourcePosition> {
        Some(self.cross_state.cursor.clone())
    }

    fn next_char(&mut self) -> Result<Option<char>, TokenizerError> {
        let c = if let Some(c) = self.put_back.take() {
            Some(c)
        } else if let Some(c) = self.unread.as_mut().and_then(|unread| unread.chars.pop()) {
            Some(c)
        } else {
            let c = self
                .char_reader
                .next()
                .transpose()
                .map_err(TokenizerError::ReadError)?;
            self.text.extend(c);
            self.chars_read += 1;
            if self.chars_read.is_multiple_of(CHARS_PER_BUDGET_CHECK)
                && PARSE_BUDGET
                    .get()
                    .is_some_and(|fits| !fits(self.tokens_read, self.chars_read))
            {
                return Err(TokenizerError::TooLarge {
                    tokens: self.tokens_read,
                    chars: self.chars_read,
                });
            }
            c
        };

        if let Some(ch) = c {
            if ch == '\n' {
                self.cross_state.cursor.line += 1;
                self.cross_state.cursor.column = 1;
            } else {
                self.cross_state.cursor.column += 1;
            }
            self.cross_state.cursor.index += 1;
        }

        if let Some(unread) = self.unread.take_if(|unread| unread.chars.is_empty()) {
            self.cross_state.cursor = unread.resume_at;
        }

        Ok(c)
    }

    fn consume_char(&mut self) -> Result<(), TokenizerError> {
        let _ = self.next_char()?;
        Ok(())
    }

    fn peek_char(&mut self) -> Result<Option<char>, TokenizerError> {
        if let Some(c) = self.put_back {
            return Ok(Some(c));
        }
        if let Some(c) = self.unread.as_ref().and_then(|unread| unread.chars.last()) {
            return Ok(Some(*c));
        }

        match self.char_reader.peek() {
            Some(result) => match result {
                Ok(c) => Ok(Some(*c)),
                Err(_) => Err(TokenizerError::FailedDecoding),
            },
            None => Ok(None),
        }
    }

    /// Returns the character after the next one (not a newline), consuming neither.
    fn peek_second_char(&mut self) -> Result<Option<char>, TokenizerError> {
        if self.put_back.is_none()
            && let Some(unread) = &self.unread
            && let Some(last) = unread.chars.len().checked_sub(1)
        {
            // The next char is unread; so is the one after it, unless it's the input's next.
            if let Some(second) = last.checked_sub(1).map(|i| unread.chars[i]) {
                return Ok(Some(second));
            }
            return match self.char_reader.peek() {
                Some(Ok(c)) => Ok(Some(*c)),
                Some(Err(_)) => Err(TokenizerError::FailedDecoding),
                None => Ok(None),
            };
        }

        let Some(first) = self.next_char()? else {
            return Ok(None);
        };
        let second = self.peek_char();
        self.put_back = Some(first);
        self.cross_state.cursor.column -= 1;
        self.cross_state.cursor.index -= 1;
        second
    }

    /// Takes the text read so far.
    pub fn take_text(&mut self) -> String {
        std::mem::take(&mut self.text)
    }

    /// Consumes the rest of a nested expansion, whose opening (e.g., `$(`) has already been
    /// appended to `state`'s token, appending the rest to it as well.
    fn consume_nested_expansion(
        &mut self,
        state: &mut TokenParseState,
        expansion: NestedExpansion,
    ) -> Result<(), TokenizerError> {
        // This function and `next_token` are mutually recursive, as deep as the *input* nests
        // expansions; bound it so pathological input can't overflow the stack.
        let depth = self.cross_state.frame.depth + 1;
        if depth > MAX_EXPANSION_NESTING {
            return Err(TokenizerError::ExpansionNestingTooDeep);
        }

        // Push a frame for the expansion's contents, where none of the enclosing frame's state
        // applies: they're all part of one word, so none of their tokens can be (or end) a
        // here tag pending before it, and they can't be in a `((...))` command. Pop it
        // (restoring the enclosing frame) once they end.
        let frame = ExpansionFrame {
            expansion: Some(expansion),
            depth,
            closers_needed: expansion.closers_after_opening(),
            cases: (expansion == NestedExpansion::CommandSubstitution).then(CaseTracker::new),
            ..ExpansionFrame::default()
        };

        // Frames share the queue of tokens, but none are queued across a push or pop: tokens
        // are only read from the input (and so expansions only consumed) once the queue is
        // empty, and consuming one leaves it empty.
        debug_assert!(self.cross_state.queued_tokens.is_empty());
        let start = self.cross_state.cursor.clone();
        let enclosing = std::mem::replace(&mut self.cross_state.frame, frame);
        let result = self.consume_expansion_contents(state, expansion, start);
        debug_assert!(result.is_err() || self.cross_state.queued_tokens.is_empty());
        self.cross_state.frame = enclosing;
        result
    }

    /// Consumes the tokens of a nested expansion's contents, through its closing char,
    /// appending their text to `state`'s token.
    fn consume_expansion_contents(
        &mut self,
        state: &mut TokenParseState,
        expansion: NestedExpansion,
        start: SourcePosition,
    ) -> Result<(), TokenizerError> {
        let mut bodies = String::new();

        loop {
            let result = self.read_token()?;
            if let (Some(cases), Some(token)) = (&mut self.cross_state.frame.cases, &result.token) {
                cases.note(token);
            }

            match result.reason {
                // The bodies set aside go after the rest of the line holding their tags.
                TokenEndReason::UnescapedNewLine => state.append_str(&std::mem::take(&mut bodies)),
                TokenEndReason::ExpansionClosingChar => {
                    // The closing char comes next; consume it too.
                    let closing_char = self
                        .next_char()?
                        .ok_or_else(|| expansion.unterminated_error(start.clone()))?;

                    let here_state = &self.cross_state.frame.here_state;
                    if here_state.awaiting_tag() {
                        // The expansion ended right after a here-document operator, as in
                        // `$(cat <<)`.
                        return Err(TokenizerError::MissingHereTag(closing_char.to_string()));
                    } else if matches!(here_state, HereState::NextLineIsHereDoc)
                        && self.read_bodies_left_pending
                    {
                        self.read_here_doc_bodies_left_pending(state)?;
                    }

                    state.append_char(closing_char);
                    return Ok(());
                }
                TokenEndReason::EndOfInput => return Err(expansion.unterminated_error(start)),
                _ => (),
            }

            append_expansion_token(state, &mut bodies, &result);
        }
    }

    /// Reads the bodies of here-documents still pending when a nested expansion's contents
    /// end, as in `$(cat <<EOF)`, completing the expansion's text: appends to `state`'s token
    /// the tokens held back for them, then the bodies, as though the line ended just before
    /// the expansion's closing char (consumed, but not yet appended).
    ///
    /// Bash accepts this (with a warning), reading the bodies from the lines after the current
    /// one, ahead of any other here-documents pending by then. So set the rest of the line
    /// aside, read the bodies, and put it back to be tokenized as though they weren't there.
    fn read_here_doc_bodies_left_pending(
        &mut self,
        state: &mut TokenParseState,
    ) -> Result<(), TokenizerError> {
        let rest_of_line_start = self.cross_state.cursor.clone();
        let mut rest_of_line = vec![];
        while let Some(c) = self.next_char()? {
            rest_of_line.push(c);
            if c == '\n' {
                break;
            }
        }

        // As when a line ends, the held tokens come out in order, with the bodies (and end
        // tags) interleaved; the bodies go after all of them.
        self.cross_state.frame.here_state = HereState::InHereDocs;
        self.cross_state.frame.here_body_after_line = last_line_read(&self.cross_state.cursor);
        let mut bodies = String::new();
        while !matches!(self.cross_state.frame.here_state, HereState::None)
            || !self.cross_state.queued_tokens.is_empty()
        {
            let result = self.read_token()?;
            append_expansion_token(state, &mut bodies, &result);
        }
        state.append_str(&bodies);
        state.append_char('\n');

        if !rest_of_line.is_empty() {
            rest_of_line.reverse();
            let resume_at = std::mem::replace(&mut self.cross_state.cursor, rest_of_line_start);
            self.unread = Some(UnreadChars {
                chars: rest_of_line,
                resume_at,
            });
        }

        Ok(())
    }

    /// Consumes a `$` or backquote (`c`, the next char) and whatever expansion it begins
    /// (e.g., `$(...)`, `${...}`, `` `...` ``), appending all of it to `state`'s token.
    /// `in_double_quotes` says whether `c` is inside double quotes, which `state` doesn't
    /// always track (e.g., within an extglob pattern).
    #[allow(clippy::unwrap_in_result)]
    fn consume_dollar_or_backquote(
        &mut self,
        state: &mut TokenParseState,
        c: char,
        in_double_quotes: bool,
    ) -> Result<(), TokenizerError> {
        if c == '$' {
            // Consume the '$' so we can peek beyond.
            self.consume_char()?;

            // Now peek beyond to see what we have.
            let char_after_dollar_sign = self.peek_char()?;
            match char_after_dollar_sign {
                Some('(') => {
                    // Add the '$' we already consumed to the token.
                    state.append_char('$');

                    // Consume the '(' and add it to the token.
                    state.append_char(self.next_char()?.unwrap());

                    // Check to see if this is possibly an arithmetic expression
                    // (i.e., one that starts with `$((`).
                    let expansion = if matches!(self.peek_char()?, Some('(')) {
                        // Consume the second '(' and add it to the token.
                        state.append_char(self.next_char()?.unwrap());
                        NestedExpansion::ArithmeticExpansion
                    } else {
                        NestedExpansion::CommandSubstitution
                    };

                    self.consume_nested_expansion(state, expansion)?;
                }

                Some('[') => {
                    // Add the '$' we already consumed to the token.
                    state.append_char('$');

                    // Consume the '[' and add it to the token.
                    state.append_char(self.next_char()?.unwrap());

                    self.consume_nested_expansion(
                        state,
                        NestedExpansion::LegacyArithmeticExpansion,
                    )?;
                }

                Some('{') => {
                    // Add the '$' we already consumed to the token.
                    state.append_char('$');

                    // Consume the '{' and add it to the token.
                    state.append_char(self.next_char()?.unwrap());

                    let expansion = if matches!(self.peek_char()?, Some(' ' | '\t' | '\n' | '|')) {
                        NestedExpansion::FunctionSubstitution
                    } else {
                        NestedExpansion::ParameterExpansion
                    };
                    self.consume_nested_expansion(state, expansion)?;
                }
                // `$$` is a parameter of its own; whatever follows it starts nothing.
                Some('$') => {
                    self.consume_char()?;
                    state.append_str("$$");
                }

                // `$'...'` is ANSI-C quoting, but only outside double quotes.
                Some('\'') if !in_double_quotes => {
                    state.append_char('$');
                    state.quote_mode = QuoteMode::AnsiC(self.cross_state.cursor.clone());
                    state.append_char(self.next_char()?.unwrap());
                }

                _ => {
                    // This is either a different character, or else the end of the string.
                    // Either way, add the '$' we already consumed to the token.
                    state.append_char('$');
                }
            }
        } else {
            // We look for the terminating backquote. First disable normal consumption and
            // consume the starting backquote.
            let backquote_pos = self.cross_state.cursor.clone();
            self.consume_char()?;

            // Add the opening backquote to the token.
            state.append_char(c);

            // Now continue until we see an unescaped backquote.
            let mut escaping_enabled = false;
            let mut done = false;
            while !done {
                // Read (and consume) the next char.
                let next_char_in_backquote = self.next_char()?;
                if let Some(cib) = next_char_in_backquote {
                    // Include it in the token no matter what.
                    state.append_char(cib);

                    // Watch out for escaping.
                    if !escaping_enabled && cib == '\\' {
                        escaping_enabled = true;
                    } else {
                        // Look for an unescaped backquote to terminate.
                        if !escaping_enabled && cib == '`' {
                            done = true;
                        }
                        escaping_enabled = false;
                    }
                } else {
                    return Err(TokenizerError::UnterminatedBackquote(backquote_pos));
                }
            }
        }

        Ok(())
    }

    /// Returns the next token from the input stream.
    ///
    /// Within a nested expansion's contents, the closing char that ends the expansion ends the
    /// token in progress and is then reported on its own (see
    /// [`TokenEndReason::ExpansionClosingChar`]), and blanks are kept in tokens so that the
    /// expansion's original text can be reproduced.
    pub fn next_token(&mut self) -> Result<TokenizeResult, TokenizerError> {
        let result = self.read_token()?;
        if result.token.is_some() {
            self.tokens_read += 1;
        }
        Ok(result)
    }

    /// Reads the next token of the current frame; see [`Tokenizer::next_token`].
    #[expect(clippy::cognitive_complexity)]
    #[expect(clippy::if_same_then_else)]
    #[expect(clippy::panic_in_result_fn)]
    #[expect(clippy::too_many_lines)]
    #[allow(clippy::unwrap_in_result)]
    fn read_token(&mut self) -> Result<TokenizeResult, TokenizerError> {
        let mut state = TokenParseState::new(&self.cross_state.cursor);
        let mut result: Option<TokenizeResult> = None;

        let expansion = self.cross_state.frame.expansion;
        let closing_char = expansion.map(NestedExpansion::closing_char);
        let include_space = expansion.is_some();
        // Directly inside `${...}`, text is a word, not a command: bash recognizes no
        // here-documents, comments or extglobs there.
        let in_parameter_expansion = expansion == Some(NestedExpansion::ParameterExpansion);
        let in_arithmetic_expansion = expansion.is_some_and(NestedExpansion::is_arithmetic);

        while result.is_none() {
            // First satisfy token results from our queue. Once we exhaust the queue then
            // we'll look at the input stream.
            if !self.cross_state.queued_tokens.is_empty() {
                return Ok(self.cross_state.queued_tokens.remove(0));
            }

            let next = self.peek_char()?;
            let c = next.unwrap_or('\0');

            if std::mem::take(&mut self.cross_state.dash_follows_duplication) && c == '-' {
                self.consume_char()?;
                state.append_char(c);
                result =
                    state.delimit_current_token(TokenEndReason::Other, &mut self.cross_state)?;
                continue;
            }

            // When we hit the end of the input, then we're done with the current token (if there is
            // one).
            if next.is_none() {
                // TODO(tokenizer): Verify we're not waiting on some terminating character?
                // Verify we're out of all quotes.
                if state.in_escape {
                    if matches!(state.quote_mode, QuoteMode::None) {
                        // A backslash that ends the input is an ordinary character, as in
                        // bash (`echo \` prints it); it is already in the token.
                        state.in_escape = false;
                    } else {
                        return Err(TokenizerError::UnterminatedEscapeSequence);
                    }
                }
                match state.quote_mode {
                    QuoteMode::None => (),
                    QuoteMode::AnsiC(pos) => {
                        return Err(TokenizerError::UnterminatedAnsiCQuote(pos));
                    }
                    QuoteMode::Single(pos) => {
                        return Err(TokenizerError::UnterminatedSingleQuote(pos));
                    }
                    QuoteMode::Double(pos) => {
                        return Err(TokenizerError::UnterminatedDoubleQuote(pos));
                    }
                }

                // Verify we're not in a here document.
                if !matches!(self.cross_state.frame.here_state, HereState::None) {
                    // If the input ends while a here tag is expected, finish the tag in
                    // progress so it's recorded (and reported below); without one, the tag
                    // is missing.
                    if self.cross_state.frame.here_state.awaiting_tag() && state.started_token() {
                        state.delimit_current_token(
                            TokenEndReason::EndOfInput,
                            &mut self.cross_state,
                        )?;
                    }
                    if self.cross_state.frame.here_state.awaiting_tag() {
                        return Err(TokenizerError::MissingHereTagAtEndOfInput);
                    }

                    // Only a body can end at an end tag. Outside one, an empty tag would
                    // "match" on every pass without making progress, looping forever.
                    if matches!(self.cross_state.frame.here_state, HereState::InHereDocs)
                        && self.remove_here_end_tag(&mut state, &mut result, false)?
                    {
                        // If we hit end tag without a trailing newline, try to get next token.
                        continue;
                    }

                    // The body being read began after `here_body_after_line`; any other starts
                    // at the end of the input.
                    let last_line = last_line_read(&self.cross_state.cursor);
                    let frame = &self.cross_state.frame;
                    let reading_body = matches!(frame.here_state, HereState::InHereDocs);
                    let documents = frame
                        .current_here_tags
                        .iter()
                        .enumerate()
                        .map(|(i, tag)| {
                            let tag_text = tag.tag.trim();
                            UnterminatedHereDocument {
                                tag: tag_text.to_owned(),
                                delimiter: if tag.tag_was_escaped_or_quoted {
                                    unquote_str(tag_text)
                                } else {
                                    tag_text.to_owned()
                                },
                                position: tag.position.clone(),
                                line: if i == 0 && reading_body {
                                    frame.here_body_after_line
                                } else {
                                    last_line
                                },
                            }
                        })
                        .collect();
                    return Err(TokenizerError::UnterminatedHereDocuments(documents));
                }

                result = state
                    .delimit_current_token(TokenEndReason::EndOfInput, &mut self.cross_state)?;
            //
            // Handle being in a here document.
            //
            } else if matches!(self.cross_state.frame.here_state, HereState::InHereDocs) {
                //
                // For now, just include the character in the current token. We also check
                // if there are leading tabs to be removed.
                //
                if !self.cross_state.frame.current_here_tags.is_empty()
                    && self.cross_state.frame.current_here_tags[0].remove_tabs
                    && (!state.started_token() || state.current_token().ends_with('\n'))
                    && c == '\t'
                {
                    // Consume it but don't include it.
                    self.consume_char()?;
                } else if c == '\\'
                    && self
                        .cross_state
                        .frame
                        .current_here_tags
                        .first()
                        .is_some_and(|tag| !tag.tag_was_escaped_or_quoted)
                    && state
                        .current_token()
                        .chars()
                        .rev()
                        .take_while(|c| *c == '\\')
                        .count()
                        % 2
                        == 0
                {
                    // In an unquoted here-document, an unescaped backslash-newline joins the
                    // lines, as bash reads it (a delimiter joined to the line before it no
                    // longer ends the document).
                    self.consume_char()?;
                    if matches!(self.peek_char()?, Some('\n')) {
                        self.consume_char()?;
                    } else {
                        state.append_char(c);
                    }
                } else {
                    self.consume_char()?;
                    state.append_char(c);

                    // See if this was a newline character following the terminating here tag.
                    if c == '\n' {
                        self.remove_here_end_tag(&mut state, &mut result, true)?;
                    }
                }
            //
            // Look for the closing char that ends the nested expansion being consumed (one that
            // closes an opener in its contents is read like any other char, below). An operator
            // in progress is delimited first, below, so that it takes effect: a newline may start
            // a here-doc body, and a `<<` expects its tag (and reports it missing). Any other
            // token in progress is delimited here, leaving the closing char to be reported on
            // its own next time around.
            //
            } else if state.unquoted()
                && !state.in_operator()
                && closing_char == Some(c)
                && self.cross_state.frame.closers_needed == 1
                && !self.cross_state.frame.ends_case_pattern(c)
            {
                let reason = if state.started_token() {
                    TokenEndReason::Other
                } else {
                    TokenEndReason::ExpansionClosingChar
                };
                result = state.delimit_current_token(reason, &mut self.cross_state)?;
            } else if state.in_operator() {
                //
                // We're in an operator. See if this character continues an operator, or if it
                // must be a separate token (because it wouldn't make a prefix of an operator).
                //

                let mut hypothetical_token = state.current_token().to_owned();
                hypothetical_token.push(c);

                if state.unquoted() && self.is_operator(hypothetical_token.as_ref()) {
                    self.consume_char()?;
                    state.append_char(c);
                } else {
                    assert!(state.started_token());

                    //
                    // N.B. If the completed operator indicates a here-document, then keep
                    // track that the *next* token should be the here-tag.
                    //
                    // In an arithmetic context, don't consider << and <<- special. They're
                    // not here-docs, they're either a left-shift operator or a left-shift
                    // operator followed by a unary minus operator.
                    //
                    if in_arithmetic_expansion || in_parameter_expansion {
                        // Operators have no effect here: arithmetic contents are arithmetic
                        // throughout, and `${...}` contents are a word, not a command.
                    } else if self.cross_state.frame.arithmetic_command_parens > 0 {
                        // A `((...))` command ends at the `)` that balances its first `(`.
                        let parens = &mut self.cross_state.frame.arithmetic_command_parens;
                        if state.is_specific_operator("(") {
                            *parens += 1;
                        } else if state.is_specific_operator(")") {
                            *parens -= 1;
                        }
                    } else if state.is_specific_operator("<<") {
                        self.cross_state.frame.here_state =
                            HereState::NextTokenIsHereTag { remove_tabs: false };
                    } else if state.is_specific_operator("<<-") {
                        self.cross_state.frame.here_state =
                            HereState::NextTokenIsHereTag { remove_tabs: true };
                    } else if state.is_specific_operator("(") && c == '(' {
                        // A `((...))` command starts with this `(`.
                        self.cross_state.frame.arithmetic_command_parens = 1;
                    }

                    let reason = if state.current_token() == "\n" {
                        TokenEndReason::UnescapedNewLine
                    } else {
                        TokenEndReason::OperatorEnd
                    };

                    let dash_follows = c == '-'
                        && (state.is_specific_operator(">&") || state.is_specific_operator("<&"));
                    result = state.delimit_current_token(reason, &mut self.cross_state)?;
                    self.cross_state.dash_follows_duplication = dash_follows;
                }
            //
            // See if this is a character that changes the current escaping/quoting state.
            //
            } else if does_char_newly_affect_quoting(&state, c) {
                if c == '\\' {
                    // Consume the backslash ourselves so we can peek past it.
                    self.consume_char()?;

                    if matches!(self.peek_char()?, Some('\n')) {
                        // Make sure the newline char gets consumed too.
                        self.consume_char()?;

                        // Make sure to include neither the backslash nor the newline character.
                    } else {
                        state.in_escape = true;
                        state.append_char(c);
                    }
                } else if c == '\'' {
                    // (A `$'` was already taken as ANSI-C quoting where its `$` was read.)
                    state.quote_mode = QuoteMode::Single(self.cross_state.cursor.clone());
                    self.consume_char()?;
                    state.append_char(c);
                } else if c == '\"' {
                    state.quote_mode = QuoteMode::Double(self.cross_state.cursor.clone());
                    self.consume_char()?;
                    state.append_char(c);
                }
            }
            //
            // Handle end of single-quote, double-quote, or ANSI-C quote.
            else if !state.in_escape
                && matches!(
                    state.quote_mode,
                    QuoteMode::Single(..) | QuoteMode::AnsiC(..)
                )
                && c == '\''
            {
                state.quote_mode = QuoteMode::None;
                self.consume_char()?;
                state.append_char(c);
            } else if !state.in_escape
                && matches!(state.quote_mode, QuoteMode::Double(..))
                && c == '\"'
            {
                state.quote_mode = QuoteMode::None;
                self.consume_char()?;
                state.append_char(c);
            }
            //
            // Handle end of escape sequence.
            // TODO(tokenizer): Handle double-quote specific escape sequences.
            else if state.in_escape {
                state.in_escape = false;
                self.consume_char()?;
                state.append_char(c);
            } else if (state.unquoted()
                || (matches!(state.quote_mode, QuoteMode::Double(_)) && !state.in_escape))
                && (c == '$' || c == '`')
            {
                // TODO(tokenizer): handle quoted $ or ` in a double quote
                let in_double_quotes = matches!(state.quote_mode, QuoteMode::Double(_));
                self.consume_dollar_or_backquote(&mut state, c, in_double_quotes)?;
            }
            //
            // In a command's first words, `NAME[` starts an array element to assign to. As bash
            // does, read through the matching `]` as part of the word, blanks and operators
            // included (`b[x > 2]=y`).
            else if c == '['
                && self.cross_state.frame.command_position
                && expansion.is_none()
                && state.unquoted()
                && !state.in_operator()
                && is_valid_name(state.current_token())
            {
                self.consume_char()?;
                state.append_char(c);
                self.consume_array_subscript(&mut state)?;
            }
            //
            // A word of a compound array assignment that starts with `[` starts with a subscript
            // (`a=([ 1 ]=x)`): as in bash, read through the matching `]` as part of the word,
            // blanks included.
            else if c == '['
                && self.cross_state.frame.compound_assignment
                && expansion.is_none()
                && !state.started_token()
            {
                self.consume_char()?;
                state.append_char(c);
                self.consume_array_subscript(&mut state)?;
            }
            //
            // [Extension]
            // If extended globbing is enabled, the last consumed character is an
            // unquoted start of an extglob pattern, *and* if the current character
            // is an open parenthesis, then this begins an extglob pattern.
            else if c == '('
                && self.options.enable_extended_globbing
                && !in_parameter_expansion
                && state.unquoted()
                && !state.in_operator()
                && state
                    .current_token()
                    .ends_with(|x| Self::can_start_extglob(x))
            {
                // Consume the '(' and append it.
                self.consume_char()?;
                state.append_char(c);

                let mut paren_depth = 1;
                // The char that closes the current quote, and whether backslash
                // escapes within it (it doesn't in '...', but does in "..." and $'...').
                let mut quote: Option<(char, bool)> = None;
                let mut after_dollar = false;

                // Keep consuming until we see the matching end ')'. Parens inside
                // quotes are literal pattern characters, not delimiters. As in bash,
                // `$(...)` and `${...}` are only nested constructs inside double
                // quotes; elsewhere their parens simply count toward the nesting.
                while paren_depth > 0 {
                    let Some(extglob_char) = self.peek_char()? else {
                        return Err(TokenizerError::UnterminatedExtendedGlob(
                            self.cross_state.cursor.clone(),
                        ));
                    };
                    let was_after_dollar = std::mem::take(&mut after_dollar);

                    let starts_nested_construct = match quote {
                        None => extglob_char == '`',
                        Some(('"', _)) => matches!(extglob_char, '`' | '$'),
                        Some(_) => false,
                    };
                    if starts_nested_construct {
                        // A `$` only gets here inside double quotes, so it's never taken as
                        // starting `$'...'`, which would set `state`'s quote mode rather than
                        // this loop's own `quote`.
                        let in_double_quotes = quote.is_some();
                        self.consume_dollar_or_backquote(
                            &mut state,
                            extglob_char,
                            in_double_quotes,
                        )?;
                        continue;
                    }

                    // Include it in the token.
                    self.consume_char()?;
                    state.append_char(extglob_char);

                    match extglob_char {
                        // Take the escaped char as-is. If the input ends instead, the next
                        // iteration reports the unterminated extglob.
                        '\\' if quote.is_none_or(|(_, escapes)| escapes) => {
                            if let Some(escaped_char) = self.next_char()? {
                                state.append_char(escaped_char);
                            }
                        }
                        c if quote.is_some_and(|(close, _)| close == c) => quote = None,
                        _ if quote.is_some() => (),
                        '\'' => quote = Some(('\'', was_after_dollar)),
                        '"' => quote = Some(('"', true)),
                        // `$$` is a parameter, not a `$` that could start `$'`.
                        '$' => after_dollar = !was_after_dollar,
                        '(' => paren_depth += 1,
                        ')' => paren_depth -= 1,
                        _ => (),
                    }
                }
            //
            // As in bash, `<(` or `>(` inside a word (`--file=<(list)`), or starting an element
            // of a compound array assignment (`a=(<(list))`), is a process substitution read as
            // part of the word.
            //
            } else if matches!(c, '<' | '>')
                && !self.options.sh_mode
                && state.unquoted()
                && !state.in_operator()
                && !in_arithmetic_expansion
                && self.cross_state.frame.arithmetic_command_parens == 0
                && if state.started_token() {
                    !state.only_blanks_so_far()
                } else {
                    self.cross_state.frame.compound_assignment
                }
                && self.peek_second_char()? == Some('(')
            {
                self.consume_char()?;
                state.append_char(c);
                self.consume_char()?;
                state.append_char('(');
                self.consume_nested_expansion(&mut state, NestedExpansion::CommandSubstitution)?;
            //
            // If the character *can* start an operator, then it will.
            //
            } else if state.unquoted() && can_start_operator(c) {
                // `NAME=(` (or `NAME+=(`) opens a compound array assignment, and its `)` closes
                // it.
                if c == '(' && state.started_token() {
                    self.cross_state.frame.compound_assignment =
                        is_assignment_word(state.current_token())
                            && state.current_token().ends_with('=');
                } else if c == ')' {
                    self.cross_state.frame.compound_assignment = false;
                }
                if state.started_token() {
                    result = state.delimit_current_token(
                        TokenEndReason::OperatorStart,
                        &mut self.cross_state,
                    )?;
                } else {
                    state.token_is_operator = true;
                    self.consume_char()?;
                    state.append_char(c);
                    self.cross_state.frame.note_unquoted_char(c);
                }
            //
            // Whitespace gets discarded (and delimits tokens).
            //
            } else if state.unquoted() && is_blank(c) {
                if state.started_token() {
                    result = state.delimit_current_token(
                        TokenEndReason::NonNewLineBlank,
                        &mut self.cross_state,
                    )?;

                    // Where blanks are kept, this one begins the next token, as written.
                    if include_space {
                        continue;
                    }
                } else if include_space {
                    state.append_char(c);
                } else {
                    // Make sure we don't include this char in the token range.
                    state.start_position.column += 1;
                    state.start_position.index += 1;
                }

                self.consume_char()?;
            }
            //
            // N.B. Inside a parameter expansion, everything left belongs to the word, even
            // where no token was started: a `#` there never starts a comment (e.g., `${#x}`).
            //
            // Elsewhere, the `!only_blanks_so_far` clause keeps a comment recognizable inside a
            // nested expansion. Blanks are kept in tokens there, so a `#` after them follows a
            // token in progress; being only blanks, that token isn't a word, and the `#` still
            // starts a comment (e.g., in `$( #'<newline>)`).
            //
            else if !state.token_is_operator
                && (in_parameter_expansion
                    || (state.started_token() && !(c == '#' && state.only_blanks_so_far())))
            {
                self.consume_char()?;
                state.append_char(c);
                if state.unquoted() {
                    self.cross_state.frame.note_unquoted_char(c);
                }
            } else if c == '#'
                && !in_arithmetic_expansion
                && self.cross_state.frame.arithmetic_command_parens == 0
            {
                // Consume the '#'.
                self.consume_char()?;

                let mut done = false;
                while !done {
                    done = match self.peek_char()? {
                        Some('\n') => true,
                        None => true,
                        _ => {
                            // Consume the peeked char; it's part of the comment.
                            self.consume_char()?;
                            false
                        }
                    };
                }
                // Re-start loop as if the comment never happened.
            } else if state.started_token() {
                // In all other cases where we have an in-progress token, we delimit here.
                result =
                    state.delimit_current_token(TokenEndReason::Other, &mut self.cross_state)?;
            } else {
                // If we got here, then we don't have a token in progress and we're not starting an
                // operator. Add the character to a new token.
                self.consume_char()?;
                state.append_char(c);
                self.cross_state.frame.note_unquoted_char(c);
            }
        }

        let result = result.unwrap();

        Ok(result)
    }

    /// Consumes an array subscript through its matching `]` (the `[` already consumed), quotes
    /// and nested brackets included, appending it to the token.
    fn consume_array_subscript(
        &mut self,
        state: &mut TokenParseState,
    ) -> Result<(), TokenizerError> {
        let mut depth = 1;
        let mut quote = None;
        while depth > 0 {
            let Some(c) = self.next_char()? else {
                return Err(TokenizerError::UnterminatedExpansion(']'));
            };
            state.append_char(c);
            match (quote, c) {
                (Some('\''), '\'') | (Some('"'), '"') => quote = None,
                (Some('\''), _) => (),
                (_, '\\') => {
                    if let Some(escaped) = self.next_char()? {
                        state.append_char(escaped);
                    }
                }
                (Some(_), _) => (),
                (None, '\'' | '"') => quote = Some(c),
                (None, '[') => depth += 1,
                (None, ']') => depth -= 1,
                _ => (),
            }
        }
        Ok(())
    }

    fn remove_here_end_tag(
        &mut self,
        state: &mut TokenParseState,
        result: &mut Option<TokenizeResult>,
        ends_with_newline: bool,
    ) -> Result<bool, TokenizerError> {
        // Bail immediately if we don't even have a *starting* here tag.
        if self.cross_state.frame.current_here_tags.is_empty() {
            return Ok(false);
        }

        let next_here_tag = &self.cross_state.frame.current_here_tags[0];

        let tag_str: Cow<'_, str> = if next_here_tag.tag_was_escaped_or_quoted {
            unquote_str(next_here_tag.tag.as_str()).into()
        } else {
            next_here_tag.tag.as_str().into()
        };

        let tag_str = if !ends_with_newline {
            tag_str
                .strip_suffix('\n')
                .unwrap_or_else(|| tag_str.as_ref())
        } else {
            tag_str.as_ref()
        };

        // At the end of input, the tag's line may lack its newline (`cat <<EOF⏎body⏎EOF`). An
        // empty tag would then match the nothing after the last newline, which isn't a line: as
        // in bash, its body only ends at an empty line.
        if tag_str.is_empty() {
            return Ok(false);
        }

        if let Some(current_token_without_here_tag) = state.current_token().strip_suffix(tag_str) {
            // Make sure that was either the start of the here document, or there
            // was a newline between the preceding part
            // and the tag.
            if current_token_without_here_tag.is_empty()
                || current_token_without_here_tag.ends_with('\n')
            {
                state.replace_with_here_doc(current_token_without_here_tag.to_owned());

                // Delimit the end of the here-document body.
                *result = state.delimit_current_token(
                    TokenEndReason::HereDocumentBodyEnd,
                    &mut self.cross_state,
                )?;

                return Ok(true);
            }
        }
        Ok(false)
    }

    const fn can_start_extglob(c: char) -> bool {
        matches!(c, '@' | '!' | '?' | '+' | '*')
    }

    fn is_operator(&self, s: &str) -> bool {
        // Handle non-POSIX operators.
        if !self.options.sh_mode && matches!(s, "<<<" | "&>" | "&>>" | ";;&" | ";&" | "|&") {
            return true;
        }

        matches!(
            s,
            "&" | "&&"
                | "("
                | ")"
                | ";"
                | ";;"
                | "\n"
                | "|"
                | "||"
                | "<"
                | ">"
                | ">|"
                | "<<"
                | ">>"
                | "<&"
                | ">&"
                | "<<-"
                | "<>"
        )
    }
}

impl<R: ?Sized + std::io::BufRead> Iterator for Tokenizer<'_, R> {
    type Item = Result<TokenizeResult, TokenizerError>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_token() {
            #[expect(clippy::manual_map)]
            Ok(result) => match result.token {
                Some(_) => Some(Ok(result)),
                None => None,
            },
            Err(e) => Some(Err(e)),
        }
    }
}

/// Appends the text of a token from a nested expansion's contents to the expansion's text in
/// `state`'s token, except for here-document bodies (and end tags): they come out ahead of the
/// rest of the line holding their tags, so they're set aside in `bodies`, to follow it.
fn append_expansion_token(
    state: &mut TokenParseState,
    bodies: &mut String,
    result: &TokenizeResult,
) {
    let text = result.token.as_ref().map_or("", Token::to_str);
    match result.reason {
        TokenEndReason::HereDocumentBodyStart => bodies.push('\n'),
        TokenEndReason::HereDocumentBodyEnd | TokenEndReason::HereDocumentEndTag => {
            bodies.push_str(text);
        }
        _ => state.append_str(text),
    }
}

/// Whether `c` starts an operator outside quotes.
pub(crate) const fn can_start_operator(c: char) -> bool {
    matches!(c, '&' | '(' | ')' | ';' | '\n' | '|' | '<' | '>')
}

pub(crate) const fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Where the tokens of a command substitution are in the `case` commands open in it, so that the
/// `)` ending a pattern is not taken for the one closing the substitution (bash reads the
/// substitution as a command).
#[derive(Clone, Debug)]
struct CaseTracker {
    /// For each open `case`, where its tokens are.
    open: Vec<CaseState>,
    /// Whether the next word starts a command, so a `case` there opens one.
    command_start: bool,
    /// Whether the current pattern began with its optional `(`.
    pattern_paren: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CaseState {
    /// After `case WORD`, before `in`.
    ExpectIn,
    /// In a pattern list, before its `)`.
    Pattern,
    /// In the commands after a pattern list.
    Body,
}

impl CaseTracker {
    const fn new() -> Self {
        Self {
            open: vec![],
            command_start: true,
            pattern_paren: false,
        }
    }

    /// Notes a token of the substitution.
    fn note(&mut self, token: &Token) {
        match token {
            Token::Word(word, _) => {
                let word = word.trim_matches(is_blank);
                // Blanks kept in a token of their own are no word.
                if word.is_empty() {
                    return;
                }
                match (self.open.last(), word) {
                    // In a pattern list, only `esac` is a reserved word.
                    (open, "case") if self.command_start && open != Some(&CaseState::Pattern) => {
                        self.open.push(CaseState::ExpectIn);
                    }
                    (Some(CaseState::ExpectIn), "in") => {
                        self.open.pop();
                        self.open.push(CaseState::Pattern);
                    }
                    (Some(CaseState::Pattern), "esac") => {
                        self.open.pop();
                    }
                    (Some(CaseState::Body), "esac") if self.command_start => {
                        self.open.pop();
                    }
                    _ => (),
                }
                self.command_start = matches!(
                    word,
                    "then" | "do" | "else" | "elif" | "if" | "while" | "until" | "{" | "!" | "time"
                );
            }
            Token::Operator(operator, _) => {
                let operator = operator.trim_matches(is_blank);
                if matches!(operator, ";;" | ";&" | ";;&")
                    && self.open.last() == Some(&CaseState::Body)
                {
                    self.open.pop();
                    self.open.push(CaseState::Pattern);
                }
                if operator == "(" && self.open.last() == Some(&CaseState::Pattern) {
                    self.pattern_paren = true;
                }
                // A pattern list ends at its `)`, closing its optional `(` too.
                if operator == ")" && self.open.last() == Some(&CaseState::Pattern) {
                    self.open.pop();
                    self.open.push(CaseState::Body);
                    self.pattern_paren = false;
                    self.command_start = true;
                    return;
                }
                self.command_start = matches!(
                    operator,
                    ";" | "&" | "&&" | "||" | "|" | "|&" | "(" | "\n" | ";;" | ";&" | ";;&"
                );
            }
        }
    }

    /// Whether a `)` read now ends a case pattern that has no `(` of its own, rather than
    /// closing a parenthesis. A pattern's optional `(` is closed by its `)`, which still
    /// balances it.
    fn in_unparenthesized_pattern(&self) -> bool {
        self.open.last() == Some(&CaseState::Pattern) && !self.pattern_paren
    }
}

/// Whether `s` is a valid variable name.
/// The line of the last character read, given the position after it: the line before when that
/// character was a newline.
const fn last_line_read(cursor: &SourcePosition) -> usize {
    if cursor.column == 1 && cursor.line > 1 {
        cursor.line - 1
    } else {
        cursor.line
    }
}

fn is_valid_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether the word after a token is still among a command's first words, where it can be an
/// assignment: after a control operator or a reserved word that starts a command, or after an
/// assignment in that position.
fn starts_command_words(token: &str, is_operator: bool, command_position: bool) -> bool {
    // A case pattern, not a command, follows `;;`, `;&` and `;;&`.
    if is_operator {
        return matches!(
            token,
            ";" | "&" | "&&" | "||" | "|" | "|&" | "(" | ")" | "\n"
        );
    }
    if matches!(
        token,
        "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{" | "time"
    ) {
        return true;
    }
    command_position && is_assignment_word(token)
}

/// Whether `token` looks like an assignment: a name, an optional subscript, then `=` or `+=`.
pub(crate) fn is_assignment_word(token: &str) -> bool {
    let name_len = token
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(token.len());
    let (name, mut rest) = token.split_at(name_len);
    if !is_valid_name(name) {
        return false;
    }
    if rest.starts_with('[') {
        let mut depth = 0;
        let Some(end) = rest.find(|c| {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => (),
            }
            depth == 0
        }) else {
            return false;
        };
        rest = rest.get(end + 1..).unwrap_or_default();
    }
    rest.starts_with('=') || rest.starts_with("+=")
}

const fn does_char_newly_affect_quoting(state: &TokenParseState, c: char) -> bool {
    // If we're currently escaped, then nothing affects quoting.
    if state.in_escape {
        return false;
    }

    match state.quote_mode {
        // When we're in a double quote or ANSI-C quote, only a subset of escape
        // sequences are recognized.
        QuoteMode::Double(_) | QuoteMode::AnsiC(_) => {
            if c == '\\' {
                // TODO(tokenizer): handle backslash in double quote
                true
            } else {
                false
            }
        }
        // When we're in a single quote, nothing affects quoting.
        QuoteMode::Single(_) => false,
        // When we're not already in a quote, then we can straightforwardly look for a
        // quote mark or backslash.
        QuoteMode::None => is_quoting_char(c),
    }
}

const fn is_quoting_char(c: char) -> bool {
    matches!(c, '\\' | '\'' | '\"')
}

/// Return a string with all the quoting removed, honoring POSIX quote semantics.
///
/// Inside single quotes every character (including backslash) is literal; inside
/// double quotes backslash escapes only `$`, `` ` ``, `"`, `\`, and newline (line
/// continuation) and is otherwise retained; outside quotes backslash escapes the
/// next character.
///
/// # Arguments
///
/// * `s` - The string to unquote.
pub fn unquote_str(s: &str) -> String {
    enum Quote {
        None,
        Single,
        Double,
    }

    let mut result = String::new();
    let mut quote = Quote::None;
    let mut in_escape = false;

    for c in s.chars() {
        match quote {
            Quote::None => {
                if in_escape {
                    result.push(c);
                    in_escape = false;
                } else {
                    match c {
                        '\\' => in_escape = true,
                        '\'' => quote = Quote::Single,
                        '"' => quote = Quote::Double,
                        c => result.push(c),
                    }
                }
            }
            Quote::Single => {
                if c == '\'' {
                    quote = Quote::None;
                } else {
                    result.push(c);
                }
            }
            Quote::Double => {
                if in_escape {
                    in_escape = false;
                    match c {
                        '$' | '`' | '"' | '\\' => result.push(c),
                        '\n' => (),
                        c => {
                            result.push('\\');
                            result.push(c);
                        }
                    }
                } else {
                    match c {
                        '\\' => in_escape = true,
                        '"' => quote = Quote::None,
                        c => result.push(c),
                    }
                }
            }
        }
    }

    result
}

#[cfg(test)]
mod tests {

    use super::*;
    use anyhow::Result;
    use insta::assert_ron_snapshot;
    use pretty_assertions::{assert_eq, assert_matches};

    #[derive(serde::Serialize, serde::Deserialize)]
    struct TokenizerResult<'a> {
        input: &'a str,
        result: Vec<Token>,
    }

    fn test_tokenizer(input: &str) -> Result<TokenizerResult<'_>> {
        Ok(TokenizerResult {
            input,
            result: tokenize_str(input)?,
        })
    }

    #[test]
    fn tokenize_empty() -> Result<()> {
        let tokens = tokenize_str("")?;
        assert_eq!(tokens.len(), 0);
        Ok(())
    }

    #[test]
    fn tokenize_line_continuation() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r"a\
bc"
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_operators() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("a>>b")?);
        Ok(())
    }

    #[test]
    fn tokenize_comment() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r"a #comment
"
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_comment_in_command_substitution() {
        // A comment inside `$( )` is a comment however many blanks precede its `#`, even though
        // blanks are kept in tokens there, so the apostrophe in its text doesn't open a quote.
        // The comment is dropped from the text reconstructed for the substitution, leaving just
        // the blanks that preceded it, as written.
        for prefix in ["", " ", "  ", "   ", "\t", "\t\t", " \t", "\t "] {
            let input = format!("$({prefix}# it's a comment\n)\n");
            let tokens = tokenize_str(input.as_str()).unwrap();
            let token_strs: Vec<_> = tokens.iter().map(Token::to_str).collect();
            assert_eq!(
                token_strs,
                [format!("$({prefix}\n)").as_str(), "\n"],
                "tokenizing {input:?}"
            );
        }
    }

    #[test]
    fn tokenize_comment_at_eof() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(r"a #comment")?);
        Ok(())
    }

    #[test]
    fn tokenize_empty_here_doc() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r"cat <<HERE
HERE
"
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_here_doc() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r"cat <<HERE
SOMETHING
HERE
echo after
"
        )?);
        assert_ron_snapshot!(test_tokenizer(
            r"cat <<HERE
SOMETHING
HERE
"
        )?);
        assert_ron_snapshot!(test_tokenizer(
            r"cat <<HERE
SOMETHING
HERE

"
        )?);
        assert_ron_snapshot!(test_tokenizer(
            r"cat <<HERE
SOMETHING
HERE"
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_here_doc_with_tab_removal() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r"cat <<-HERE
	SOMETHING
	HERE
"
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_here_doc_with_other_tokens() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r"cat <<EOF | wc -l
A B C
1 2 3
D E F
EOF
"
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_multiple_here_docs() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r"cat <<HERE1 <<HERE2
SOMETHING
HERE1
OTHER
HERE2
echo after
"
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_unterminated_here_doc() {
        let result = tokenize_str(
            r"cat <<HERE
SOMETHING
",
        );
        assert!(result.is_err());
    }

    #[test]
    fn tokenize_here_tag_with_unterminated_expansion() {
        // An expansion in a here tag, left open at the end of the input. What's inside it (often
        // just blanks here) is part of the tag's word, not a tag of its own, so the input simply
        // ends mid-expansion.
        for input in [
            "<<E$[\t\t",
            "<<-E$[\t\t",
            "<<E$(\t\t",
            "<<E$((\t\t",
            "<<E\"$[\t\t",
            "x <<$(( )",
            "cat <<'' $(",
        ] {
            assert_matches!(
                tokenize_str(input),
                Err(TokenizerError::UnterminatedExpansion(_)
                    | TokenizerError::UnterminatedArithmetic(..)),
                "for {input:?}"
            );
        }
    }

    #[test]
    fn tokenize_here_doc_with_empty_quoted_tag_at_end_of_input() {
        // Tags that are empty once unquoted, with the input ending before any body. An empty tag
        // matches anywhere, but only a body can end at it, and none has started.
        for input in ["cat <<'' ", "cat <<\"\" "] {
            assert_matches!(
                tokenize_str(input),
                Err(TokenizerError::UnterminatedHereDocuments(..)),
                "for {input:?}"
            );
        }
    }

    #[test]
    fn tokenize_here_tag_containing_expansions() {
        for tag in ["$(x)", "E${x}", "$((1 + 2))", "$[1]", "$(echo  a)", "\r"] {
            let input = std::format!("cat <<{tag}\nbody\n{tag}\n");
            assert_matches!(
                tokenize_str(input.as_str()),
                Ok(tokens) if tokens.iter().any(|t| matches!(t, Token::Word(w, _) if w == "body\n")),
                "for {input:?}"
            );
        }
    }

    #[test]
    fn tokenize_missing_here_tag_reports_what_was_found() {
        for (input, found) in [
            ("cat <<\n", "\n"),
            ("cat <<;", ";"),
            ("cat <<)|$(\n)", ")"),
            ("echo $(cat <<  )", ")"),
            ("echo $(cat <<)", ")"),
            ("echo \"$(cat <<-)\"", ")"),
        ] {
            assert_matches!(
                tokenize_str(input),
                Err(TokenizerError::MissingHereTag(actual)) if actual == found,
                "for {input:?}"
            );
        }
    }

    #[test]
    fn tokenize_input_ending_where_here_tag_expected_is_incomplete() {
        // More input could still supply the tag, as after a line continuation.
        for input in ["cat << ", "cat << \\\n", "cat <<\\\n"] {
            assert_matches!(
                tokenize_str(input),
                Err(e) if e.is_incomplete(),
                "for {input:?}"
            );
        }
    }

    #[test]
    fn tokenize_here_doc_operator_in_parameter_expansion_is_literal() {
        // Bash recognizes no operators directly inside `${...}`.
        for word in ["${x:-<<}", "${x:-<< foo}", "${x:-a<<b}", "${x:-<<-EOF}"] {
            let input = std::format!("echo {word}\n");
            assert_matches!(
                tokenize_str(input.as_str()),
                Ok(tokens) if tokens.iter().any(|t| matches!(t, Token::Word(w, _) if w == word)),
                "for {input:?}"
            );
        }
    }

    #[test]
    fn tokenize_words_verbatim() {
        for word in [
            // Extglob-like text inside `${...}` is just text.
            "${u:-a@(}",
            // `$$` is a parameter; neither a `{` nor a `'` after it starts anything.
            "$${u",
            "$$'a\\'x",
            // Nor does a `'` after an escaped `$`.
            "\\$'a\\'x",
            // Brackets nest in `$[...]`, as in array subscripts, but not those in quotes or
            // nested expansions.
            "$[ a[1] + 1 ]",
            "$[ a[ a[0] ] ]",
            "$[ ${a[1]} + 1 ]",
            "$[ $[1] + a[$[0]] ]",
            "$[ \"[\" ]",
            // A `$'` in double quotes starts nothing, even in an extglob.
            "@(\"$'x'\")",
            // Blanks inside `${...}` are kept as they are.
            "\"${x:-a\tb}\"",
        ] {
            assert_matches!(
                tokenize_str(word),
                Ok(tokens) if matches!(tokens.as_slice(), [Token::Word(w, _)] if w == word),
                "for {word:?}"
            );
        }
    }

    #[test]
    fn tokenize_here_doc_left_open_by_command_substitution() -> Result<()> {
        // The body is read from the lines after the substitution's, ahead of any other
        // here-documents pending by then, and becomes part of the substitution's text.
        for (input, expected) in [
            (
                "x=\"$(cat <<EOF)\"\nbody\nEOF\n",
                &["x=\"$(cat <<EOF\nbody\nEOF\n)\"", "\n"][..],
            ),
            (
                "echo \"[$(cat <<EOF | tr a-z A-Z)]\"\nbody\nEOF\n",
                &["echo", "\"[$(cat <<EOF | tr a-z A-Z\nbody\nEOF\n)]\"", "\n"],
            ),
            (
                "echo \"[$(cat <<A; cat <<-B)]\"\na\nA\n\tb\n\tB\n",
                &["echo", "\"[$(cat <<A; cat <<-B\na\nA\nb\nB\n)]\"", "\n"],
            ),
            (
                "echo \"[$(echo $(cat <<EOF))]\"\nbody\nEOF\n",
                &["echo", "\"[$(echo $(cat <<EOF\nbody\nEOF\n))]\"", "\n"],
            ),
            (
                "echo \"[${x:-$(cat <<EOF)}]\"\nbody\nEOF\n",
                &["echo", "\"[${x:-$(cat <<EOF\nbody\nEOF\n)}]\"", "\n"],
            ),
            (
                "cat <<A; echo \"[$(cat <<B)]\"\nb\nB\na\nA\n",
                &[
                    "cat",
                    "<<",
                    "A",
                    "a\n",
                    "A",
                    ";",
                    "echo",
                    "\"[$(cat <<B\nb\nB\n)]\"",
                    "\n",
                ],
            ),
            (
                "echo \"[$(cat <<A)]\" \"[$(cat <<B)]\"\na\nA\nb\nB\n",
                &[
                    "echo",
                    "\"[$(cat <<A\na\nA\n)]\"",
                    "\"[$(cat <<B\nb\nB\n)]\"",
                    "\n",
                ],
            ),
        ] {
            let tokens = tokenize_str(input)?;
            let token_strs: Vec<_> = tokens.iter().map(Token::to_str).collect();
            assert_eq!(token_strs, expected, "for {input:?}");
        }

        // The rest of the line keeps its place in the input, and the next line follows the body.
        let tokens = tokenize_str("echo \"$(cat <<EOF)\" x\nbody\nEOF\ny\n")?;
        let positions: Vec<_> = tokens
            .iter()
            .map(|t| {
                (
                    t.to_str(),
                    t.location().start.line,
                    t.location().start.column,
                )
            })
            .collect();
        assert_eq!(
            positions,
            [
                ("echo", 1, 1),
                ("\"$(cat <<EOF\nbody\nEOF\n)\"", 1, 6),
                ("x", 1, 21),
                ("\n", 1, 22),
                ("y", 4, 1),
                ("\n", 4, 2),
            ]
        );

        Ok(())
    }

    #[test]
    fn tokenize_unterminated_here_doc_names_its_tag() {
        assert_matches!(
            tokenize_str("cat <<]|$[\n]"),
            Err(TokenizerError::UnterminatedHereDocuments(documents))
                if documents.len() == 1 && documents[0].tag == "]"
        );
    }

    #[test]
    fn tokenize_deeply_nested_expansions_is_bounded() {
        // The input chooses how deeply expansions nest, and consuming them recurses, so the
        // nesting must be bounded rather than overflow the stack.
        for (open, close) in [("$(", ")"), ("\"$(", ")\""), ("${x:-", "}"), ("$[", "]")] {
            let input = std::format!("echo {}x{}", open.repeat(10_000), close.repeat(10_000));
            assert_matches!(
                tokenize_str(input.as_str()),
                Err(TokenizerError::ExpansionNestingTooDeep),
                "for {open:?}"
            );
        }
    }

    #[test]
    fn tokenize_nesting_up_to_limit() {
        let nested = |depth: u32| {
            let depth = depth as usize;
            tokenize_str(&std::format!(
                "echo {}x{}",
                "$(".repeat(depth),
                ")".repeat(depth)
            ))
        };
        assert!(nested(MAX_EXPANSION_NESTING).is_ok());
        assert_matches!(
            nested(MAX_EXPANSION_NESTING + 1),
            Err(TokenizerError::ExpansionNestingTooDeep)
        );
    }

    #[test]
    fn tokenize_missing_here_tag() {
        let result = tokenize_str(
            r"cat <<
",
        );
        assert!(result.is_err());
    }

    #[test]
    fn tokenize_here_doc_in_command_substitution() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r"echo $(cat <<HERE
TEXT
HERE
)"
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_here_doc_in_double_quoted_command_substitution() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r#"echo "$(cat <<HERE
TEXT
HERE
)""#
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_here_doc_in_double_quoted_command_substitution_with_space() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r#"echo "$(cat << HERE
TEXT
HERE
)""#
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_complex_here_docs_in_command_substitution() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(
            r"echo $(cat <<HERE1 <<HERE2 | wc -l
TEXT
HERE1
OTHER
HERE2
)"
        )?);
        Ok(())
    }

    #[test]
    fn tokenize_simple_backquote() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(r"echo `echo hi`")?);
        Ok(())
    }

    #[test]
    fn tokenize_backquote_with_escape() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(r"echo `echo\`hi`")?);
        Ok(())
    }

    #[test]
    fn tokenize_unterminated_backquote() {
        assert_matches!(
            tokenize_str("`"),
            Err(TokenizerError::UnterminatedBackquote(_))
        );
    }

    #[test]
    fn tokenize_unterminated_command_substitution() {
        // $( is consumed before the tokenizer knows whether it's $( or $((,
        // so it goes through consume_nested_expansion and yields UnterminatedExpansion.
        assert_matches!(
            tokenize_str("$("),
            Err(TokenizerError::UnterminatedExpansion(')'))
        );
    }

    #[test]
    fn command_substitution_body_stops_at_closing_paren() -> Result<()> {
        let options = TokenizerOptions::default();
        assert_eq!(
            command_substitution_body("echo hi) rest", &options)?,
            "echo hi"
        );
        assert_eq!(
            command_substitution_body(r#"echo ")" (a)) rest"#, &options)?,
            r#"echo ")" (a)"#
        );
        assert_eq!(
            command_substitution_body("cat <<'EOF'\n\"it's ) `\nEOF\n) rest", &options)?,
            "cat <<'EOF'\n\"it's ) `\nEOF\n"
        );
        // A `)` right after the newline that starts a here-doc body belongs to the body.
        assert_eq!(
            command_substitution_body("cat <<E\n)\nE\n) rest", &options)?,
            "cat <<E\n)\nE\n"
        );
        assert_eq!(
            command_substitution_body("cat <<E\n)\nE\necho after) rest", &options)?,
            "cat <<E\n)\nE\necho after"
        );
        // A here-doc left open by the command (or by a substitution nested in it) doesn't
        // matter: only the text before the `)` is wanted, and any body would follow it.
        assert_eq!(
            command_substitution_body("cat <<EOF) rest\n", &options)?,
            "cat <<EOF"
        );
        assert_eq!(
            command_substitution_body("echo $(cat <<EOF)) rest\n", &options)?,
            "echo $(cat <<EOF)"
        );
        // A quoted `)` in an extglob closes neither the pattern nor the command.
        assert_eq!(
            command_substitution_body(r#"printf "%s" @(")")) rest"#, &options)?,
            r#"printf "%s" @(")")"#
        );
        // Multi-byte characters inside and after the command.
        assert_eq!(
            command_substitution_body("echo “é”) ü", &options)?,
            "echo “é”"
        );
        Ok(())
    }

    #[test]
    fn command_substitution_body_unterminated() {
        let options = TokenizerOptions::default();
        assert_matches!(
            command_substitution_body("echo hi", &options),
            Err(TokenizerError::UnterminatedExpansion(')'))
        );
        assert_matches!(
            command_substitution_body("echo 'hi)", &options),
            Err(TokenizerError::UnterminatedSingleQuote(_))
        );
    }

    #[test]
    fn tokenize_unterminated_arithmetic_expansion() {
        assert_matches!(
            tokenize_str("$(("),
            Err(TokenizerError::UnterminatedArithmetic(')', _))
        );
    }

    #[test]
    fn tokenize_unterminated_legacy_arithmetic_expansion() {
        assert_matches!(
            tokenize_str("$["),
            Err(TokenizerError::UnterminatedArithmetic(']', _))
        );
    }

    #[test]
    fn tokenize_command_substitution() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("a$(echo hi)b c")?);
        Ok(())
    }

    #[test]
    fn tokenize_command_substitution_with_subshell() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("$( (:) )")?);
        Ok(())
    }

    #[test]
    fn tokenize_command_substitution_containing_extglob() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("echo $(echo !(x))")?);
        Ok(())
    }

    #[test]
    fn tokenize_extglob_with_quotes_and_escapes() -> Result<()> {
        for (input, expected) in [
            // Quoted parens don't close the pattern.
            (r#"@(")") y"#, [r#"@(")")"#, "y"]),
            (r"@(a|')'|b)x y", [r"@(a|')'|b)x", "y"]),
            (r#"@("(") y"#, [r#"@("(")"#, "y"]),
            // Escaped quote inside double quotes doesn't end the quoting.
            (r#"@("\")") y"#, [r#"@("\")")"#, "y"]),
            // Backslash is literal inside single quotes.
            (r"@('\')x y", [r"@('\')x", "y"]),
            // Escaped quote outside quotes doesn't start quoting.
            (r#"@(\") y"#, [r#"@(\")"#, "y"]),
            (r"@(\)) y", [r"@(\))", "y"]),
            // Backslash escapes a quote inside ANSI-C quotes, but not inside `\$'...'`.
            (r"@($'\'')x y", [r"@($'\'')x", "y"]),
            (r"@($'a\')'|b) y", [r"@($'a\')'|b)", "y"]),
            (r"@(\$'a\')x y", [r"@(\$'a\')x", "y"]),
            // `$$` is a parameter, so a quote after it is ANSI-C only if a third `$` follows.
            (r"@($$'a\')x y", [r"@($$'a\')x", "y"]),
            (r"@($$$'\'')x y", [r"@($$$'\'')x", "y"]),
            // Backquotes are a region of their own: quotes inside them don't nest.
            (r"@(}`'`)x y", [r"@(}`'`)x", "y"]),
            (r#"@(`echo \\"`)x y"#, [r#"@(`echo \\"`)x"#, "y"]),
            (r"@(`$'\'`)x y", [r"@(`$'\'`)x", "y"]),
            (r#"@(`echo ")"`)x y"#, [r#"@(`echo ")"`)x"#, "y"]),
            // Inside double quotes, `$(...)` and backquotes are nested constructs.
            (r#"@("$(echo ")")")x y"#, [r#"@("$(echo ")")")x"#, "y"]),
            (r#"@("`echo "\)"`")x y"#, [r#"@("`echo "\)"`")x"#, "y"]),
            (r#"@("${u:-"}"}")x y"#, [r#"@("${u:-"}"}")x"#, "y"]),
            (r#"@($")")x y"#, [r#"@($")")x"#, "y"]),
            // Nesting still counts unquoted parens; each quote kind hides the other.
            (r#"+(a|@(b|")")|'"') y"#, [r#"+(a|@(b|")")|'"')"#, "y"]),
        ] {
            let tokens = tokenize_str(input)?;
            let token_strs: Vec<_> = tokens.iter().map(Token::to_str).collect();
            assert_eq!(token_strs, expected, "input: {input}");
        }
        Ok(())
    }

    #[test]
    fn tokenize_unterminated_construct_in_extglob() {
        // Each of these leaves a quote, backquote, or `$(` inside the extglob open.
        for input in [r#"@("$(\$"\))x"#, r#"@($"$(\)")x"#, r"@(`)x", r#"@("`)")x"#] {
            assert!(tokenize_str(input).is_err(), "input: {input}");
        }
    }

    #[test]
    fn tokenize_unterminated_extglob() {
        for input in [r"@(a", r#"@(")""#, r"@(')'", r"@(\)"] {
            assert_matches!(
                tokenize_str(input),
                Err(TokenizerError::UnterminatedExtendedGlob(_)),
                "input: {input}"
            );
        }
    }

    #[test]
    fn tokenize_arithmetic_expression() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("a$((1+2))b c")?);
        Ok(())
    }

    #[test]
    fn tokenize_arithmetic_expression_with_space() -> Result<()> {
        // N.B. The spacing comes out a bit odd, but it gets processed okay
        // by later stages.
        assert_ron_snapshot!(test_tokenizer("$(( 1 ))")?);
        Ok(())
    }
    #[test]
    fn tokenize_arithmetic_expression_with_parens() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("$(( (0) ))")?);
        Ok(())
    }

    #[test]
    fn tokenize_special_parameters() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("$$")?);
        assert_ron_snapshot!(test_tokenizer("$@")?);
        assert_ron_snapshot!(test_tokenizer("$!")?);
        assert_ron_snapshot!(test_tokenizer("$?")?);
        assert_ron_snapshot!(test_tokenizer("$*")?);
        Ok(())
    }

    #[test]
    fn tokenize_unbraced_parameter_expansion() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("$x")?);
        assert_ron_snapshot!(test_tokenizer("a$x")?);
        Ok(())
    }

    #[test]
    fn tokenize_unterminated_parameter_expansion() {
        assert_matches!(
            tokenize_str("${x"),
            Err(TokenizerError::UnterminatedVariable(_))
        );
    }

    #[test]
    fn tokenize_braced_parameter_expansion() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("${x}")?);
        assert_ron_snapshot!(test_tokenizer("a${x}b")?);
        Ok(())
    }

    #[test]
    fn tokenize_braced_parameter_expansion_with_escaping() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(r"a${x\}}b")?);
        Ok(())
    }

    #[test]
    fn tokenize_whitespace() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer("1 2 3")?);
        Ok(())
    }

    #[test]
    fn tokenize_escaped_whitespace() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(r"1\ 2 3")?);
        Ok(())
    }

    #[test]
    fn tokenize_single_quote() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(r"x'a b'y")?);
        Ok(())
    }

    #[test]
    fn tokenize_double_quote() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(r#"x"a b"y"#)?);
        Ok(())
    }

    #[test]
    fn tokenize_double_quoted_command_substitution() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(r#"x"$(echo hi)"y"#)?);
        Ok(())
    }

    #[test]
    fn tokenize_double_quoted_arithmetic_expression() -> Result<()> {
        assert_ron_snapshot!(test_tokenizer(r#"x"$((1+2))"y"#)?);
        Ok(())
    }

    #[test]
    fn test_quote_removal() {
        assert_eq!(unquote_str(r#""hello""#), "hello");
        assert_eq!(unquote_str(r"'hello'"), "hello");
        assert_eq!(unquote_str(r#""hel\"lo""#), r#"hel"lo"#);
        // Single quotes are fully literal (POSIX): backslash is an ordinary character.
        assert_eq!(unquote_str(r"'\n'"), r"\n");
        assert_eq!(unquote_str(r"'hel\lo'"), r"hel\lo");
        // Double quotes: backslash escapes only $ ` " \ and newline; otherwise retained.
        assert_eq!(unquote_str(r#""a\nb""#), r"a\nb");
        assert_eq!(unquote_str(r#""a\\b""#), r"a\b");
        assert_eq!(unquote_str(r#""a\$b""#), "a$b");
        // Outside quotes, backslash escapes the next character.
        assert_eq!(unquote_str(r"hel\'lo"), "hel'lo");
    }

    #[test]
    fn tokenize_dash_after_duplication_as_its_own_word() -> Result<()> {
        // As bash reads it: `>&-1` closes stdout and passes `1` on as a word.
        let words = |input: &str| -> Result<Vec<String>> {
            Ok(tokenize_str(input)?
                .iter()
                .map(|token| token.to_str().to_owned())
                .collect())
        };
        assert_eq!(words("echo x >&-1")?, ["echo", "x", ">&", "-", "1"]);
        assert_eq!(words("cat <&-x")?, ["cat", "<&", "-", "x"]);
        assert_eq!(words("echo 2>&-")?, ["echo", "2", ">&", "-"]);
        assert_eq!(words("echo >&1-")?, ["echo", ">&", "1-"]);
        Ok(())
    }

    #[test]
    fn tokenize_expansions_after_here_doc_operator() -> Result<()> {
        // Tokens after a here tag wait for the here-document's body, but the pieces of a nested
        // construct are not tokens of that line: `${f}` stays whole instead of losing its `f`.
        let strs = |input: &str| -> Result<Vec<String>> {
            Ok(tokenize_str(input)?
                .iter()
                .map(|t| t.to_str().to_owned())
                .collect())
        };
        assert_eq!(
            strs("cat <<EOF > \"${f}\" $(echo x) $((1+2)) $[3]\nhello\nEOF\n")?,
            [
                "cat",
                "<<",
                "EOF",
                "hello\n",
                "EOF",
                ">",
                "\"${f}\"",
                "$(echo x)",
                "$((1+2))",
                "$[3]",
                "\n"
            ]
        );
        // A substitution spanning lines ends before the pending body starts.
        assert_eq!(
            strs("cat <<EOF; x=$(\necho hi\n)\nbody\nEOF\n")?,
            [
                "cat",
                "<<",
                "EOF",
                "body\n",
                "EOF",
                ";",
                "x=$(\necho hi\n)",
                "\n"
            ]
        );
        // An unquoted here-document joins backslash-newline, unless the backslash is escaped;
        // a quoted one keeps it.
        assert_eq!(
            strs("cat <<EOF\na \\\nb \\\\\nc\nEOF\n")?,
            ["cat", "<<", "EOF", "a b \\\\\nc\n", "EOF", "\n"]
        );
        assert_eq!(
            strs("cat <<'EOF'\na \\\nb\nEOF\n")?,
            ["cat", "<<", "'EOF'", "a \\\nb\n", "EOF", "\n"]
        );
        // A here tag spelled with an expansion is the tag, literally.
        assert_eq!(
            strs("cat <<${x}\nbody\n${x}\n")?,
            ["cat", "<<", "${x}", "body\n", "${x}", "\n"]
        );
        Ok(())
    }

    #[test]
    fn tokenize_here_documents_in_command_substitutions() -> Result<()> {
        // A `)` in the body of a here-document inside `$( )` does not close it.
        assert_eq!(
            tokenize_str("x=$(cat <<EOF\n)\nEOF\n); echo")?
                .iter()
                .map(|t| t.to_str().to_owned())
                .collect::<Vec<_>>(),
            ["x=$(cat <<EOF\n)\nEOF\n)", ";", "echo"]
        );
        Ok(())
    }

    #[test]
    fn tokenize_process_substitutions_in_words() -> Result<()> {
        let strs = |input: &str| -> Result<Vec<String>> {
            Ok(tokenize_str(input)?
                .iter()
                .map(|t| t.to_str().to_owned())
                .collect())
        };
        // Inside a word, or starting an element of a compound array assignment, `<(` and `>(`
        // are read with the word; at a word's start they are operators, and `<` before anything
        // else still ends the word.
        assert_eq!(
            strs("x=<(echo a) cmd --f=>(cat; echo)z b<c <(d)")?,
            [
                "x=<(echo a)",
                "cmd",
                "--f=>(cat; echo)z",
                "b",
                "<",
                "c",
                "<",
                "(",
                "d",
                ")"
            ]
        );
        assert_eq!(
            strs("a=(<(true) x >(y)) b+=(<(z)); c=( <(w))")?,
            [
                "a=", "(", "<(true)", "x", ">(y)", ")", "b+=", "(", "<(z)", ")", ";", "c=", "(",
                "<(w)", ")"
            ]
        );
        assert_eq!(
            strs("f (<(x)); (( 1<(2) )); echo $(( 3>(2) ))")?,
            [
                "f",
                "(",
                "<",
                "(",
                "x",
                ")",
                ")",
                ";",
                "(",
                "(",
                "1",
                "<",
                "(",
                "2",
                ")",
                ")",
                ")",
                ";",
                "echo",
                "$(( 3>(2) ))"
            ]
        );
        Ok(())
    }

    #[test]
    fn tokenize_array_element_assignments() -> Result<()> {
        let strs = |input: &str| -> Result<Vec<String>> {
            Ok(tokenize_str(input)?
                .iter()
                .map(|t| t.to_str().to_owned())
                .collect())
        };
        // In a command's first words, an element's subscript is part of the word.
        assert_eq!(strs("b[x>2]=y")?, ["b[x>2]=y"]);
        assert_eq!(
            strs("a=1 b[1 + (2)]+=x c[\"]\" d]=z cmd a[1 + 1]=w")?,
            [
                "a=1",
                "b[1 + (2)]+=x",
                "c[\"]\" d]=z",
                "cmd",
                "a[1",
                "+",
                "1]=w"
            ]
        );
        assert_eq!(
            strs("if true; then e[a[1] > 0]=v; fi")?,
            ["if", "true", ";", "then", "e[a[1] > 0]=v", ";", "fi"]
        );
        // So is a leading subscript in a compound assignment's elements, blanks and all.
        assert_eq!(
            strs("b=([ 1 ]=x [2]=y [ a[0] ]=z [ 1 ] =w c) m+=(\n[ k\t]=v)")?,
            [
                "b=",
                "(",
                "[ 1 ]=x",
                "[2]=y",
                "[ a[0] ]=z",
                "[ 1 ]",
                "=w",
                "c",
                ")",
                "m+=",
                "(",
                "\n",
                "[ k\t]=v",
                ")"
            ]
        );
        // Not elsewhere.
        assert_eq!(strs("echo [ 1 ]")?, ["echo", "[", "1", "]"]);
        // A case pattern's `)` inside a substitution does not close it.
        assert_eq!(
            strs("x=$(case a in a) echo m;; (b|c) echo n;; esac); y=$( (echo s) )")?,
            [
                "x=$(case a in a) echo m;; (b|c) echo n;; esac)",
                ";",
                "y=$( (echo s) )"
            ]
        );
        // So does one whose pattern is the word `case`.
        assert_eq!(
            strs("x=$(case y in a) :;; case) echo c;; esac); echo after")?,
            [
                "x=$(case y in a) :;; case) echo c;; esac)",
                ";",
                "echo",
                "after"
            ]
        );
        assert_eq!(
            strs("x=$(case y in\ncase) echo c;; esac)")?,
            ["x=$(case y in\ncase) echo c;; esac)"]
        );
        // A backslash that ends the input is an ordinary character.
        assert_eq!(strs("echo a \\")?, ["echo", "a", "\\"]);
        // Legacy arithmetic ends at the bracket matching its own.
        assert_eq!(strs("echo $[a[0] < 9]")?, ["echo", "$[a[0] < 9]"]);
        assert_eq!(
            strs("echo $[+(a[x-4]) + b[1]]")?,
            ["echo", "$[+(a[x-4]) + b[1]]"]
        );
        // In arithmetic, `#` is an operator (a base), not a comment.
        assert_eq!(
            strs("(( 2#1 # 2 ))")?,
            ["(", "(", "2#1", "#", "2", ")", ")"]
        );
        Ok(())
    }

    #[test]
    fn quoted_braces_do_not_nest_in_a_command_in_braces() {
        for funsub in [
            "${ echo '{'; }",
            "${ echo \"a{b\"; }",
            "${ echo a\\{; }",
            "${ echo $'\\'{'; }",
            "${ echo '}'; }",
            "${ { echo g; }; }",
        ] {
            let tokens = uncached_tokenize_str(
                &format!("x={funsub}; echo after"),
                &TokenizerOptions::default(),
            )
            .unwrap_or_default();
            let words: Vec<&str> = tokens.iter().map(Token::to_str).collect();
            assert_eq!(
                words,
                [format!("x={funsub}").as_str(), ";", "echo", "after"],
                "{funsub}"
            );
        }
    }

    #[test]
    fn deeply_nested_constructs_fail_before_the_stack_runs_out() {
        let options = TokenizerOptions::default();
        for (open, close, depth) in [
            ("$(echo ", ")", 2000),
            ("${x:-", "}", 10_000),
            ("${ echo ", "; }", 2000),
            ("$((", "))", 10_000),
            ("$[", "]", 10_000),
        ] {
            let text = format!("echo {}x{}", open.repeat(depth), close.repeat(depth));
            assert!(
                matches!(
                    uncached_tokenize_str(&text, &options),
                    Err(TokenizerError::ExpansionNestingTooDeep)
                ),
                "{open}"
            );
            let text = format!("echo {}x{}", open.repeat(100), close.repeat(100));
            assert!(uncached_tokenize_str(&text, &options).is_ok(), "{open}");
        }
    }

    #[test]
    fn tokenizing_stops_where_the_parse_budget_says_after_a_lookahead() {
        // The same budget as below: only the first one set applies.
        set_parse_budget(|tokens, _| tokens < 100_000);
        // The budget is next checked at the `<`, which is read to see whether `(` follows it.
        let check = 49 * CHARS_PER_BUDGET_CHECK;
        let text = format!(
            "{}{}=<(true)",
            "x ".repeat(100_000),
            "y".repeat(check - 200_000 - 2)
        );
        assert!(matches!(
            uncached_tokenize_str(&text, &TokenizerOptions::default()),
            Err(TokenizerError::TooLarge { chars, .. }) if chars == check
        ));
    }

    #[test]
    fn tokenizing_stops_where_the_parse_budget_says() {
        // No other test reads near this many tokens.
        set_parse_budget(|tokens, _| tokens < 100_000);
        let text = "x ".repeat(150_000);
        assert!(matches!(
            uncached_tokenize_str(&text, &TokenizerOptions::default()),
            Err(TokenizerError::TooLarge { tokens, .. }) if tokens >= 100_000
        ));
        assert_eq!(
            uncached_tokenize_str(&"x ".repeat(1000), &TokenizerOptions::default())
                .map(|tokens| tokens.len())
                .unwrap_or_default(),
            1000
        );
    }

    #[test]
    #[allow(clippy::panic)]
    fn tokenize_unterminated_here_documents() {
        let open = |input: &str| -> Vec<(String, String, usize)> {
            match tokenize_str(input) {
                Err(TokenizerError::UnterminatedHereDocuments(documents)) => documents
                    .into_iter()
                    .map(|d| (d.tag, d.delimiter, d.line))
                    .collect(),
                other => panic!("{input:?}: {other:?}"),
            }
        };
        let doc = |tag: &str, delimiter: &str, line| (tag.to_owned(), delimiter.to_owned(), line);
        // Bash names the line read last before each body began.
        assert_eq!(
            open("cat <<\"A, B\" <<'C'\nhello\n"),
            [doc("\"A, B\"", "A, B", 1), doc("'C'", "C", 2)]
        );
        assert_eq!(
            open("echo\ncat <<A <<B <<C\na\nA\nb"),
            [doc("B", "B", 4), doc("C", "C", 5)]
        );
        assert_eq!(open("cat <<A; x=$(\necho)\nb"), [doc("A", "A", 2)]);
        // Also for a here-document left open in a command substitution.
        assert_eq!(
            open("echo \"$(cat <<EOF)\"\nbody\n"),
            [doc("EOF", "EOF", 1)]
        );
        assert_eq!(
            open("echo a\necho \"$(cat <<EOF)\"\nbody\nmore"),
            [doc("EOF", "EOF", 2)]
        );
        // The input can end on the tag itself.
        assert_eq!(open("echo a; cat <<A"), [doc("A", "A", 1)]);
    }
}

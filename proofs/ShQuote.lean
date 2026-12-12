/-
SPDX-License-Identifier: GPL-3.0-only
Copyright (C) 2016 - 2026  Darcy Bras da Silva

Shell-quote splicing is safe.

gensystray writes values into shell scripts with `sh_quote` (crates/gensystray-platform/src/runner.rs:
the macOS `.command` file of an `in_terminal` command). Up to v3.0.0-alpha.1 template values were
also spliced this way; since alpha.2 they are passed as environment variables instead. The model
covers a value put into a script as

  * unquoted context  `cmd {x}`    →  sh_quote v
  * single quotes     `cmd '{x}'`  →  '  ++ sh_quote v ++ '      (close, word, reopen)
  * double quotes     `cmd "{x}"`  →  "  ++ sh_quote v ++ "

where `sh_quote v` is `'` ++ v with every `'` replaced by `'\''` ++ `'`.

We model the part of POSIX sh token recognition (XCU 2.2 Quoting) that decides whether a
character is taken literally or is still subject to the shell (expansion, field splitting,
operators), and prove:

  for every context, value and following text, lexing  splice ++ rest  yields exactly the
  value's characters as literal tokens, followed by whatever  rest  yields, in the same
  lexer state as before the splice.

So no value can end a quote early, start a command, expand a variable, or change how the
text after it is read.

Check with:  lean proofs/ShQuote.lean
-/

namespace ShQuote

/-- Lexer state: outside quotes, inside '...', inside "...". -/
inductive St where
  | unq
  | sq
  | dq
  deriving DecidableEq, Repr

/-- A recognised character: taken literally, or still interpreted by the shell. -/
inductive Tok where
  | lit (c : Char)
  | raw (c : Char)
  deriving DecidableEq, Repr

/-- Characters a backslash escapes inside double quotes (XCU 2.2.3). -/
def dqEscapable (c : Char) : Bool :=
  c == '$' || c == '`' || c == '"' || c == '\\' || c == '\n'

/-- POSIX quoting, as far as literal-or-not goes.
    Outside quotes `\c` is literal `c`; inside single quotes everything but `'` is literal;
    inside double quotes `$` and backquote stay special. -/
def lex : St → List Char → List Tok × St
  | st, [] => ([], st)
  | .unq, c :: r =>
    if c = '\'' then lex .sq r
    else if c = '"' then lex .dq r
    else if c = '\\' then
      match r with
      | [] => ([.raw c], .unq)
      | d :: r' => let p := lex .unq r'; (.lit d :: p.1, p.2)
    else let p := lex .unq r; (.raw c :: p.1, p.2)
  | .sq, c :: r =>
    if c = '\'' then lex .unq r
    else let p := lex .sq r; (.lit c :: p.1, p.2)
  | .dq, c :: r =>
    if c = '"' then lex .unq r
    else if c = '\\' then
      match r with
      | [] => ([.raw c], .dq)
      | d :: r' =>
        let p := lex .dq r'
        if dqEscapable d then (.lit d :: p.1, p.2) else (.lit '\\' :: .lit d :: p.1, p.2)
    else if c = '$' ∨ c = '`' then let p := lex .dq r; (.raw c :: p.1, p.2)
    else let p := lex .dq r; (.lit c :: p.1, p.2)
termination_by _ l => l.length

/-! One lemma per lexer transition used below. -/

theorem unq_open_sq (r : List Char) : lex .unq ('\'' :: r) = lex .sq r := by
  rw [lex.eq_def]; simp

theorem unq_open_dq (r : List Char) : lex .unq ('"' :: r) = lex .dq r := by
  rw [lex.eq_def]; simp

theorem unq_backslash (d : Char) (r : List Char) :
    lex .unq ('\\' :: d :: r) = (.lit d :: (lex .unq r).1, (lex .unq r).2) := by
  rw [lex.eq_def]; simp

theorem sq_close (r : List Char) : lex .sq ('\'' :: r) = lex .unq r := by
  rw [lex.eq_def]; simp

theorem sq_char (c : Char) (r : List Char) (h : c ≠ '\'') :
    lex .sq (c :: r) = (.lit c :: (lex .sq r).1, (lex .sq r).2) := by
  rw [lex.eq_def]; simp [h]

theorem dq_close (r : List Char) : lex .dq ('"' :: r) = lex .unq r := by
  rw [lex.eq_def]; simp

/-- The inside of `sh_quote`: every `'` becomes `'\''`. -/
def esc : List Char → List Char
  | [] => []
  | c :: r => if c = '\'' then '\'' :: '\\' :: '\'' :: '\'' :: esc r else c :: esc r

/-- `sh_quote` from template.rs. -/
def shQuote (v : List Char) : List Char := '\'' :: esc v ++ ['\'']

/-- What `render_shell` emits for a value in each quoting context. -/
def splice : St → List Char → List Char
  | .unq, v => shQuote v
  | .sq, v => '\'' :: shQuote v ++ ['\'']
  | .dq, v => '"' :: shQuote v ++ ['"']

/-- Prepend literal tokens to a lexer result. -/
def lits (v : List Char) (r : List Tok × St) : List Tok × St :=
  (v.map Tok.lit ++ r.1, r.2)

/-- Inside single quotes, the escaped value and its closing quote yield exactly the value. -/
theorem esc_close (v rest : List Char) :
    lex .sq (esc v ++ '\'' :: rest) = lits v (lex .unq rest) := by
  induction v with
  | nil => simp [esc, lits, sq_close]
  | cons c v ih =>
    by_cases h : c = '\''
    · subst h
      simp only [esc, ↓reduceIte, List.cons_append]
      rw [sq_close, unq_backslash, unq_open_sq, ih]
      simp [lits]
    · simp only [esc, h, ↓reduceIte, List.cons_append]
      rw [sq_char _ _ h, ih]
      simp [lits]

/-- The splicing theorem: in every context, the spliced value contributes exactly its own
    characters as literal tokens, and the lexer is back in the state it started in. -/
theorem splice_literal (s : St) (v rest : List Char) :
    lex s (splice s v ++ rest) = lits v (lex s rest) := by
  cases s with
  | unq =>
    simp only [splice, shQuote, List.cons_append, List.append_assoc, List.nil_append]
    rw [unq_open_sq, esc_close]
  | sq =>
    simp only [splice, shQuote, List.cons_append, List.append_assoc, List.nil_append]
    rw [sq_close, unq_open_sq, esc_close, unq_open_sq]
  | dq =>
    simp only [splice, shQuote, List.cons_append, List.append_assoc, List.nil_append]
    rw [dq_close, unq_open_sq, esc_close, unq_open_dq]

/-- Corollary: on its own, a spliced value yields only literal tokens, one per character. -/
theorem splice_only_literals (s : St) (v : List Char) :
    (lex s (splice s v)).1 = v.map Tok.lit := by
  have h := splice_literal s v []
  rw [List.append_nil] at h
  rw [h]
  cases s <;> simp [lits, lex]

end ShQuote

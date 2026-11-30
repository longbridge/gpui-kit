;; HCL highlights — adapted from nvim-treesitter (Apache-2.0),
;; runtime/queries/hcl/highlights.scm at d3b72927d068ca6d30a7e2abf2eea660a14414a9.
;; Remapped to the highlight names used by this project's registry. The first
;; matching pattern wins here, so specific patterns come before generic ones.

(comment) @comment

[
  (quoted_template_start)
  (quoted_template_end)
  (template_literal)
] @string

[
  (template_interpolation_start)
  (template_interpolation_end)
  (template_directive_start)
  (template_directive_end)
  (strip_marker)
  (ellipsis)
  "?"
  "=>"
] @punctuation.special

[
  (heredoc_identifier)
  (heredoc_start)
] @punctuation.delimiter

(numeric_lit) @number
(bool_lit) @boolean
(null_lit) @constant

[
  "for"
  "endfor"
  "in"
  "if"
  "else"
  "endif"
] @keyword

(function_call
  (identifier) @function)

; Nested block types, such as `lifecycle` inside a resource
(body
  (block
    (body
      (block
        (identifier) @type))))

; Top-level block types, such as `resource` or `variable`
(body
  (block
    (identifier) @keyword))

(attribute
  (identifier) @property)

; { key = value }
(object_elem
  key: (expression
    (variable_expr
      (identifier) @property)))

; var.name, local.name, ...: patterns for the same node are mutually exclusive
; (the highlighter does not order same-range captures reliably)
(variable_expr
  (identifier) @variable.special
  (#any-of? @variable.special "var" "local" "module" "data" "path" "terraform" "count" "each" "self"))

(variable_expr
  (identifier) @variable
  (#not-any-of? @variable "var" "local" "module" "data" "path" "terraform" "count" "each" "self"))

(get_attr
  (identifier) @property)

[
  "!"
  "*"
  "/"
  "%"
  "+"
  "-"
  ">"
  ">="
  "<"
  "<="
  "=="
  "!="
  "&&"
  "||"
] @operator

[
  "{"
  "}"
  "["
  "]"
  "("
  ")"
] @punctuation.bracket

[
  "."
  ".*"
  ","
  "[*]"
] @punctuation.delimiter

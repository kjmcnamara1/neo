(comment) @comment
(number) @number
(string) @string
(word) @variable
((word) @keyword (#any-of? @keyword "if" "let"))
((word) @constant (#lua-match? @constant "^[A-Z][A-Z_]+$"))

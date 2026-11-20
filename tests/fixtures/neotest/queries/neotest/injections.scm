((list (word) @_w (string (string_content) @injection.content))
  (#eq? @_w "neo")
  (#set! injection.language "neotest"))

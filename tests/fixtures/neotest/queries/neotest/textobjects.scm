(list) @list.outer
(list (_) @list.inner (_)* @list.inner)
((comment) @comment.outer @comment.inner (#offset! @comment.inner 0 1 0 0))
(string (string_content) @string.inner) @string.outer

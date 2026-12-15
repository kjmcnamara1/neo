module.exports = grammar({
  name: 'neotest',
  extras: $ => [/\s/, $.comment],
  rules: {
    document: $ => repeat($._item),
    _item: $ => choice($.list, $.block, $.word, $.number, $.string),
    list: $ => seq('(', repeat($._item), ')'),
    block: $ => seq('{', field('name', $.word), repeat($._item), '}'),
    word: $ => /[A-Za-z_][A-Za-z0-9_-]*/,
    number: $ => /\d+/,
    string: $ => seq('"', optional($.string_content), '"'),
    string_content: $ => /[^"]+/,
    comment: $ => /;[^\n]*/,
  },
});

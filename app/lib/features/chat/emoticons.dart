// Classic text emoticons rendered as emoji (display only; the stored text
// is unchanged).

/// Code → emoji. Matched case-insensitively, only as whole words.
const Map<String, String> classicEmoticons = {
  ':-)': '🙂',
  ':)': '🙂',
  ':-D': '😃',
  ':D': '😃',
  ';-)': '😉',
  ';)': '😉',
  ':-(': '🙁',
  ':(': '🙁',
  ':-P': '😛',
  ':P': '😛',
  ':-O': '😮',
  ':O': '😮',
  ":'(": '😢',
  ':-|': '😐',
  ':|': '😐',
  ':-S': '😕',
  ':S': '😕',
  ':-\$': '😳',
  ':\$': '😳',
  ':-@': '😠',
  ':@': '😠',
  '8-)': '😎',
  '(H)': '😎',
  '<3': '❤️',
  '(L)': '❤️',
  '</3': '💔',
  '(U)': '💔',
  '(Y)': '👍',
  '(N)': '👎',
  '(K)': '💋',
  '(F)': '🌹',
  '(*)': '⭐',
  '(S)': '🌙',
  '(coffee)': '☕',
  '(pizza)': '🍕',
  '(cake)': '🎂',
  '(beer)': '🍺',
  '(music)': '🎵',
  '(mp)': '📱',
  '(e)': '📧',
  '(cat)': '🐱',
  '(dog)': '🐶',
};

final Map<String, String> _lower = {
  for (final e in classicEmoticons.entries) e.key.toLowerCase(): e.value,
};

final RegExp _pattern = () {
  final keys = classicEmoticons.keys.toList()..sort((a, b) => b.length.compareTo(a.length));
  final alt = keys.map(RegExp.escape).join('|');
  return RegExp('(?<=^|\\s)($alt)(?=\$|\\s|[.,!?])', caseSensitive: false);
}();

String replaceEmoticons(String text) =>
    text.replaceAllMapped(_pattern, (m) => _lower[m[1]!.toLowerCase()] ?? m[0]!);

// Unicode-mode pattern (the valid_regexps lint checks literals without the
// unicode flag, so the source is kept in a separate constant).
const String _onlyEmojiSource =
    r'^(?:\p{Extended_Pictographic}|[\u{1F3FB}-\u{1F3FF}]|\u200d|\ufe0f|\s)+$';
final RegExp _onlyEmoji = RegExp(_onlyEmojiSource, unicode: true);

/// True for short all-emoji messages (shown larger).
bool isJumboEmoji(String text) {
  final t = text.trim();
  return t.isNotEmpty && t.runes.length <= 8 && _onlyEmoji.hasMatch(t);
}

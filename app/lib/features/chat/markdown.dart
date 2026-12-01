// A small Markdown subset for messages:
//   **bold**  *italic* / _italic_  ~~strike~~  `code`  ```code block```
//   ||spoiler|| (tap to reveal)  > quote  - bullet  links (http/https/msv)
// plus @mentions (by range) and classic emoticons.
import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';

import '../../core/core_api.dart';
import '../../l10n/l10n.dart';
import 'emoticons.dart';

sealed class MdNode {
  const MdNode();
}

class MdText extends MdNode {
  const MdText(this.text);
  final String text;
}

class MdCode extends MdNode {
  const MdCode(this.text, {this.block = false});
  final String text;
  final bool block;
}

class MdLink extends MdNode {
  const MdLink(this.url);
  final String url;
}

class MdMention extends MdNode {
  const MdMention(this.text, this.accountId);
  final String text;
  final AccountId accountId;
}

enum MdStyle { bold, italic, strike, spoiler }

class MdStyled extends MdNode {
  const MdStyled(this.style, this.children);
  final MdStyle style;
  final List<MdNode> children;
}

final _url = RegExp(r'''(?:https?|msv)://[^\s<>"']+''');
final _trailingPunct = RegExp(r'[.,;:!?)\]]+$');

/// Parses inline Markdown. Unmatched delimiters stay literal.
List<MdNode> parseInline(String s) {
  final out = <MdNode>[];
  final buf = StringBuffer();
  void flush() {
    if (buf.isNotEmpty) {
      out.add(MdText(buf.toString()));
      buf.clear();
    }
  }

  bool wordChar(int i) =>
      i >= 0 && i < s.length && RegExp(r'[A-Za-z0-9]').hasMatch(s[i]);

  var i = 0;
  while (i < s.length) {
    // Code block
    if (s.startsWith('```', i)) {
      final end = s.indexOf('```', i + 3);
      if (end > i + 3) {
        flush();
        var code = s.substring(i + 3, end);
        if (code.startsWith('\n')) code = code.substring(1);
        if (code.endsWith('\n')) code = code.substring(0, code.length - 1);
        out.add(MdCode(code, block: true));
        i = end + 3;
        continue;
      }
    }
    // Inline code
    if (s[i] == '`') {
      final end = s.indexOf('`', i + 1);
      if (end > i + 1) {
        flush();
        out.add(MdCode(s.substring(i + 1, end)));
        i = end + 1;
        continue;
      }
    }
    // Links
    if ((s[i] == 'h' || s[i] == 'm') && !wordChar(i - 1)) {
      final m = _url.matchAsPrefix(s, i);
      if (m != null) {
        var url = m[0]!;
        final trail = _trailingPunct.firstMatch(url);
        if (trail != null) url = url.substring(0, trail.start);
        if (url.contains('://') && url.length > url.indexOf('://') + 3) {
          flush();
          out.add(MdLink(url));
          i += url.length;
          continue;
        }
      }
    }
    // Paired delimiters
    MdStyle? style;
    String? delim;
    if (s.startsWith('||', i)) {
      style = MdStyle.spoiler;
      delim = '||';
    } else if (s.startsWith('**', i)) {
      style = MdStyle.bold;
      delim = '**';
    } else if (s.startsWith('~~', i)) {
      style = MdStyle.strike;
      delim = '~~';
    } else if ((s[i] == '*' || s[i] == '_') && !(s[i] == '_' && wordChar(i - 1))) {
      style = MdStyle.italic;
      delim = s[i];
    }
    if (style != null && delim != null) {
      final start = i + delim.length;
      if (start < s.length && s[start] != ' ') {
        var end = s.indexOf(delim, start);
        // For "_", the closing delimiter must not be inside a word.
        while (end > 0 && delim == '_' && wordChar(end + 1)) {
          end = s.indexOf(delim, end + 1);
        }
        if (end > start && s[end - 1] != ' ') {
          flush();
          out.add(MdStyled(style, parseInline(s.substring(start, end))));
          i = end + delim.length;
          continue;
        }
      }
    }
    buf.write(s[i]);
    i++;
  }
  flush();
  return out;
}

/// Splits on mention ranges, then parses the rest as Markdown, line by line
/// (for quotes and bullets).
List<MdNode> parseMessage(String body, {bool markdown = true, List<Mention> mentions = const []}) {
  final out = <MdNode>[];
  final sorted = mentions
      .where((m) => m.start >= 0 && m.start + m.length <= body.length && m.length > 0)
      .toList()
    ..sort((a, b) => a.start.compareTo(b.start));
  var pos = 0;
  void plain(String seg) {
    if (seg.isEmpty) return;
    if (!markdown) {
      out.add(MdText(seg));
      return;
    }
    if (seg.contains('```')) {
      out.addAll(parseInline(seg));
      return;
    }
    final lines = seg.split('\n');
    for (var li = 0; li < lines.length; li++) {
      var line = lines[li];
      if (li > 0) out.add(const MdText('\n'));
      final atLineStart = li > 0 || pos == 0 || body[pos - 1] == '\n';
      if (atLineStart && line.startsWith('> ')) {
        out.add(const MdText('▎ '));
        out.add(MdStyled(MdStyle.italic, parseInline(line.substring(2))));
        continue;
      }
      if (atLineStart && (line.startsWith('- ') || line.startsWith('* '))) {
        out.add(const MdText('•  '));
        line = line.substring(2);
      }
      out.addAll(parseInline(line));
    }
  }

  for (final m in sorted) {
    if (m.start < pos) continue;
    plain(body.substring(pos, m.start));
    pos = m.start;
    out.add(MdMention(body.substring(m.start, m.start + m.length), m.accountId));
    pos = m.start + m.length;
  }
  plain(body.substring(pos));
  return out;
}

/// Renders a message body with spoilers that reveal on tap.
class MessageText extends StatefulWidget {
  const MessageText({
    super.key,
    required this.body,
    this.markdown = true,
    this.mentions = const [],
    this.emoticons = true,
    this.style,
    this.me,
    this.onLink,
  });

  final String body;
  final bool markdown;
  final List<Mention> mentions;
  final bool emoticons;
  final TextStyle? style;
  final AccountId? me;
  final void Function(String url)? onLink;

  @override
  State<MessageText> createState() => _MessageTextState();
}

class _MessageTextState extends State<MessageText> {
  final Set<int> _revealed = {};
  final List<GestureRecognizer> _recognizers = [];

  @override
  void dispose() {
    _disposeRecognizers();
    super.dispose();
  }

  void _disposeRecognizers() {
    for (final r in _recognizers) {
      r.dispose();
    }
    _recognizers.clear();
  }

  @override
  Widget build(BuildContext context) {
    _disposeRecognizers();
    final t = Theme.of(context);
    final base = widget.style ?? DefaultTextStyle.of(context).style;
    final nodes = parseMessage(widget.body, markdown: widget.markdown, mentions: widget.mentions);
    var spoilerIndex = 0;
    final fg = base.color ?? t.colorScheme.onSurface;

    String emo(String s) => widget.emoticons ? replaceEmoticons(s) : s;

    List<InlineSpan> build(List<MdNode> nodes, TextStyle style) {
      final spans = <InlineSpan>[];
      for (final n in nodes) {
        switch (n) {
          case MdText(:final text):
            spans.add(TextSpan(text: emo(text), style: style));
          case MdCode(:final text, :final block):
            spans.add(TextSpan(
              text: block ? '\n$text\n' : text,
              style: style.copyWith(
                fontFamily: 'monospace',
                fontFamilyFallback: const ['Consolas', 'Menlo', 'DejaVu Sans Mono'],
                backgroundColor: fg.withValues(alpha: 0.10),
              ),
            ));
          case MdLink(:final url):
            final r = TapGestureRecognizer()..onTap = () => widget.onLink?.call(url);
            _recognizers.add(r);
            spans.add(TextSpan(
              text: url,
              recognizer: r,
              mouseCursor: SystemMouseCursors.click,
              style: style.copyWith(decoration: TextDecoration.underline, color: style.color),
            ));
          case MdMention(:final text, :final accountId):
            final mine = accountId == widget.me;
            spans.add(TextSpan(
              text: text,
              style: style.copyWith(
                fontWeight: FontWeight.w700,
                backgroundColor: mine
                    ? t.colorScheme.tertiaryContainer.withValues(alpha: 0.8)
                    : fg.withValues(alpha: 0.08),
              ),
            ));
          case MdStyled(style: MdStyle.spoiler, :final children):
            final idx = spoilerIndex++;
            final revealed = _revealed.contains(idx);
            final r = TapGestureRecognizer()
              ..onTap = () => setState(() => revealed ? _revealed.remove(idx) : _revealed.add(idx));
            _recognizers.add(r);
            if (revealed) {
              spans.add(TextSpan(
                children: build(children, style.copyWith(backgroundColor: fg.withValues(alpha: 0.12))),
                recognizer: r,
              ));
            } else {
              final plainText = _plain(children);
              spans.add(TextSpan(
                text: plainText,
                recognizer: r,
                mouseCursor: SystemMouseCursors.click,
                semanticsLabel: context.l10n.spoilerHidden,
                style: style.copyWith(
                  color: fg.withValues(alpha: 0.0),
                  background: Paint()..color = fg.withValues(alpha: 0.55),
                ),
              ));
            }
          case MdStyled(style: final kind, :final children):
            final s2 = switch (kind) {
              MdStyle.bold => const TextStyle(fontWeight: FontWeight.w700),
              MdStyle.italic => const TextStyle(fontStyle: FontStyle.italic),
              MdStyle.strike => const TextStyle(decoration: TextDecoration.lineThrough),
              MdStyle.spoiler => const TextStyle(),
            };
            spans.addAll(build(children, style.merge(s2)));
        }
      }
      return spans;
    }

    final spans = build(nodes, base);
    final jumbo = isJumboEmoji(emo(widget.body));
    return Text.rich(
      TextSpan(children: spans),
      // From the message itself, not the app locale (first strong character).
      textDirection: contentDirection(widget.body),
      style: jumbo ? base.copyWith(fontSize: (base.fontSize ?? 14) * 2.2) : base,
    );
  }

  static String _plain(List<MdNode> nodes) => nodes
      .map((n) => switch (n) {
            MdText(:final text) => text,
            MdCode(:final text) => text,
            MdLink(:final url) => url,
            MdMention(:final text) => text,
            MdStyled(:final children) => _plain(children),
          })
      .join();
}

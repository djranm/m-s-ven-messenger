import 'dart:ui' show Locale;

import 'package:flutter_test/flutter_test.dart';
import 'package:msv/app/format.dart';
import 'package:msv/core/core_api.dart';
import 'package:msv/features/chat/emoticons.dart';
import 'package:msv/features/chat/markdown.dart';
import 'package:msv/l10n/l10n.dart';

void main() {
  test('inline markdown subset', () {
    final n = parseInline('a **b** *i* _j_ ~~s~~ `c` ||sp|| snake_case_name');
    expect(n.whereType<MdStyled>().map((s) => s.style).toList(),
        [MdStyle.bold, MdStyle.italic, MdStyle.italic, MdStyle.strike, MdStyle.spoiler]);
    expect(n.whereType<MdCode>().single.text, 'c');
    expect((n.last as MdText).text, ' snake_case_name');
  });

  test('unmatched delimiters stay literal', () {
    final n = parseInline('2 * 3 = 6 and ** nothing');
    expect(n, hasLength(1));
    expect((n.single as MdText).text, '2 * 3 = 6 and ** nothing');
  });

  test('links drop trailing punctuation; code blocks', () {
    final n = parseInline('see https://example.org/x. and ```\nfoo\n```');
    expect(n.whereType<MdLink>().single.url, 'https://example.org/x');
    expect(n.whereType<MdCode>().single.block, isTrue);
    expect(n.whereType<MdCode>().single.text, 'foo');
  });

  test('nested styles and spoilers', () {
    final n = parseInline('||**big** secret||');
    final sp = n.single as MdStyled;
    expect(sp.style, MdStyle.spoiler);
    expect((sp.children.first as MdStyled).style, MdStyle.bold);
  });

  test('mentions split by range', () {
    final id = Uuid.random();
    final n = parseMessage('hi @Sam **x**', mentions: [Mention(accountId: id, start: 3, length: 4)]);
    expect(n.whereType<MdMention>().single.text, '@Sam');
    expect(n.whereType<MdStyled>().single.style, MdStyle.bold);
  });

  test('emoticons only as whole words', () {
    expect(replaceEmoticons('hi :) (y) <3'), 'hi 🙂 👍 ❤️');
    expect(replaceEmoticons('f(x) = (y)z'), 'f(x) = (y)z');
    expect(replaceEmoticons('http://x'), 'http://x');
    expect(isJumboEmoji('👍❤️'), isTrue);
    expect(isJumboEmoji('ok 👍'), isFalse);
  });

  test('presence labels name the device', () {
    final l = lookupAppLocalizations(const Locale('en'));
    expect(presenceLabel(l, const PresenceView(overall: OverallPresence.active, device: DeviceKind.desktop)),
        'Active on desktop');
    expect(presenceLabel(l, const PresenceView(overall: OverallPresence.idle, device: DeviceKind.phone)),
        'Idle · phone');
    expect(presenceLabel(l, PresenceView.offline), 'Offline');
    expect(
        presenceLabel(l, const PresenceView(overall: OverallPresence.offline, lastSeen: LastSeen.today)),
        'Offline — Last seen today');
    expect(
        presenceLabel(l, const PresenceView(overall: OverallPresence.idle, lastSeen: LastSeen.thisWeek)),
        'Idle — Last seen this week');
    expect(
        presenceLabel(l, const PresenceView(overall: OverallPresence.active, lastSeen: LastSeen.today)),
        'Active');
    expect(disappearingLabel(l, 604800), '1 week');
    expect(disappearingLabel(l, 1209600), '2 weeks');
    expect(disappearingLabel(l, 300), '5 minutes');
    expect(disappearingLabel(l, 60), '1 minute');
  });
}

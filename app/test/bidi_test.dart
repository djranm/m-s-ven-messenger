import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/l10n/l10n.dart';

import 'helpers.dart';

/// The RichText that paints [text] (message bodies are Text.rich).
RichText paintedText(WidgetTester tester, String text) => tester
    .widgetList<RichText>(find.byType(RichText))
    .firstWhere((w) => w.text.toPlainText() == text);

void main() {
  test('content direction comes from the first strong character', () {
    expect(contentDirection('مرحبا، كيف حالك؟'), TextDirection.rtl); // Arabic
    expect(contentDirection('שלום, מה שלומך?'), TextDirection.rtl); // Hebrew
    expect(contentDirection('hello שלום'), TextDirection.ltr);
    expect(contentDirection('123 ‏שלום'), TextDirection.rtl); // digits are weak
    expect(contentDirection('👍 مرحبا'), TextDirection.rtl); // emoji are neutral
    expect(contentDirection('**שלום** world'), TextDirection.rtl); // markdown markers too
    expect(contentDirection('123 👍'), TextDirection.ltr);
    expect(contentDirection('123', fallback: TextDirection.rtl), TextDirection.rtl);

    // Only content of the other direction gets isolated inside UI strings.
    expect(isolateIfForeign('back soon', TextDirection.ltr), 'back soon');
    expect(isolateIfForeign('שלום', TextDirection.ltr), '\u2068שלום\u2069');
    expect(isolateIfForeign('שלום', TextDirection.rtl), 'שלום');
  });

  testWidgets('right-to-left messages, previews and names render RTL in an English UI',
      (tester) async {
    final t = await pumpApp(tester, wide: true);
    const arabic = 'مرحبا، كيف حالك؟';
    const hebrew = 'שלום! נתראה ב-8';
    const mixed = 'see you at שלום';

    await tester.tap(find.text('Sam Rivera'));
    await tester.pumpAndSettle();
    t.core.simulateIncomingMessage(t.core.samDm, t.core.sam, arabic);
    await tester.pumpAndSettle();
    t.core.simulateIncomingMessage(t.core.samDm, t.core.sam, hebrew);
    await tester.pumpAndSettle();
    t.core.simulateIncomingMessage(t.core.samDm, t.core.sam, mixed);
    await tester.pumpAndSettle();

    // The app itself stays left to right (English locale)...
    expect(Directionality.of(tester.element(find.text('Sam Rivera').first)), TextDirection.ltr);
    // ...while each bubble takes the direction of its own text.
    expect(paintedText(tester, arabic).textDirection, TextDirection.rtl);
    expect(paintedText(tester, hebrew).textDirection, TextDirection.rtl);
    expect(paintedText(tester, mixed).textDirection, TextDirection.ltr);
    expect(paintedText(tester, 'see you at 8 👍').textDirection, TextDirection.ltr);

    // RTL text is laid out from the right: in a wrapped bubble the text starts
    // at the right edge and its short last line ends away from the left one.
    const long = 'שלום שלום שלום שלום שלום שלום שלום שלום שלום שלום שלום שלום שלום '
        'שלום שלום שלום שלום שלום שלום שלום שלום שלום שלום שלום שלום שלום סוף';
    t.core.simulateIncomingMessage(t.core.samDm, t.core.sam, long);
    await tester.pumpAndSettle();
    final box = tester.renderObject<RenderParagraph>(
        find.byWidgetPredicate((w) => w is RichText && w.text.toPlainText() == long));
    expect(box.getOffsetForCaret(const TextPosition(offset: 0), Rect.zero).dx,
        greaterThan(box.size.width - 1));
    final end = box.getBoxesForSelection(
        TextSelection(baseOffset: long.length - 3, extentOffset: long.length));
    expect(end.first.left, greaterThan(1));

    // The chat list preview of the last message follows the message too.
    await tester.tap(find.textContaining('Chats ('));
    await tester.pumpAndSettle();
    final preview = tester.widget<Text>(find.text(long).first);
    expect(preview.textDirection, TextDirection.rtl);

    // Names: a Hebrew nickname is ordered right to left.
    await t.core.setNickname(t.core.sam, 'סם ריברה');
    await tester.pumpAndSettle();
    await tester.tap(find.text('Buddies'));
    await tester.pumpAndSettle();
    final name = tester.widget<Text>(find.text('סם ריברה').first);
    expect(name.textDirection, TextDirection.rtl);
  });
}

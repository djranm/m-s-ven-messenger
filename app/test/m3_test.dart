// M3 UI: archive, note to self, edit history, quotes of deleted/unavailable
// messages, notifications cleared elsewhere, device revocation, integrity
// warnings.
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/core/core_api.dart';

import 'chat_test.dart' show messageMenu, send;
import 'helpers.dart';

Finder tile(String title) => find.widgetWithText(ListTile, title);

void main() {
  testWidgets('archived chats move into their own section', (tester) async {
    final t = await pumpApp(tester);
    await goToChats(tester);
    expect(find.textContaining('Archived ('), findsNothing);

    await tester.longPress(tile('Sam Rivera'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Archive'));
    await tester.pumpAndSettle();

    expect(tile('Sam Rivera'), findsNothing);
    expect(find.text('Archived (1)'), findsOneWidget);
    // conversations() leaves archived chats out; the filtered call has them.
    expect((await t.core.conversations()).any((c) => c.id == t.core.samDm), isFalse);
    expect((await t.core.conversationsFiltered(includeArchived: true))
        .any((c) => c.id == t.core.samDm), isTrue);

    await tester.tap(find.text('Archived (1)'));
    await tester.pumpAndSettle();
    expect(find.text('Archived chats'), findsOneWidget);
    expect(tile('Sam Rivera'), findsOneWidget);
    expect(tile('Family'), findsNothing);

    await tester.longPress(tile('Sam Rivera'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Unarchive'));
    await tester.pumpAndSettle();
    expect(find.text('No archived chats'), findsOneWidget);
    await tester.tap(find.text('Archived chats'));
    await tester.pumpAndSettle();
    expect(tile('Sam Rivera'), findsOneWidget);
    expect(find.textContaining('Archived ('), findsNothing);
  });

  testWidgets('note to self sits near the top, below pinned chats', (tester) async {
    final t = await pumpApp(tester);
    expect(await t.core.noteToSelf(), t.core.notes);
    await goToChats(tester);

    double y(String title) => tester.getTopLeft(tile(title)).dy;
    // Its last note is the oldest message, but it comes first.
    expect(y('Note to self'), lessThan(y('Sam Rivera')));
    expect(y('Note to self'), lessThan(y('Book club')));

    await tester.longPress(tile('Book club'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Pin'));
    await tester.pumpAndSettle();
    expect(y('Book club'), lessThan(y('Note to self')));
    expect(y('Note to self'), lessThan(y('Sam Rivera')));

    await tester.tap(tile('Note to self'));
    await tester.pumpAndSettle();
    expect(richTextContaining('buy milk'), findsOneWidget);
  });

  testWidgets('edit history of an edited message', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');

    // Not offered for messages that were never edited.
    await tester.longPress(richText('see you at 8 👍'));
    await tester.pumpAndSettle();
    expect(find.text('Edit history'), findsNothing);
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();

    await messageMenu(tester, 'not yet, no spoilers!! 😛', 'Edit history');
    expect(find.text('Edit history'), findsOneWidget); // sheet title
    expect(find.textContaining('Current · '), findsOneWidget);
    expect(find.textContaining('Original · '), findsOneWidget);
    expect(richText('not yet'), findsOneWidget);
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();

    // Editing adds a version.
    await messageMenu(tester, 'not yet, no spoilers!! 😛', 'Edit');
    await tester.enterText(find.byKey(const ValueKey('composer')), 'still reading');
    await tester.tap(find.byTooltip('Save edit'));
    await tester.pumpAndSettle();
    final edited = (await t.core.messages(t.core.samDm)).firstWhere((m) => m.text == 'still reading');
    final history = await t.core.editHistory(t.core.samDm, edited.id);
    expect(history.map((e) => e.body), ['not yet', 'not yet, no spoilers!! :P', 'still reading']);

    await messageMenu(tester, 'still reading', 'Edit history');
    expect(find.textContaining('Edited · '), findsOneWidget);
    expect(find.textContaining('Original · '), findsOneWidget);
  });

  testWidgets('quotes of deleted and unavailable messages', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');

    // Markdown keeps the bubble (rendered) and the quote (raw snippet) apart.
    await send(tester, 'pizza or **pasta**?');
    await messageMenu(tester, 'pizza or pasta?', 'Reply');
    await send(tester, 'pizza obviously');
    await messageMenu(tester, 'see you at 8 👍', 'Reply');
    await send(tester, 'ok!');
    expect(find.text('pizza or **pasta**?'), findsOneWidget);

    await messageMenu(tester, 'pizza or pasta?', 'Delete for everyone');
    await tester.tap(find.widgetWithText(FilledButton, 'Delete'));
    await tester.pumpAndSettle();
    expect(find.text('Message deleted'), findsOneWidget);

    await messageMenu(tester, 'see you at 8 👍', 'Delete for me');
    await tester.tap(find.widgetWithText(FilledButton, 'Delete'));
    await tester.pumpAndSettle();
    expect(find.text('Message unavailable'), findsOneWidget);
    final last = (await t.core.messages(t.core.samDm)).last;
    expect(last.replyTo!.unavailable, isTrue);
  });

  testWidgets('notifications are withdrawn when read on another device', (tester) async {
    final t = await pumpApp(tester);
    t.core.simulateIncomingMessage(t.core.samDm, t.core.sam, 'you there?');
    await tester.pumpAndSettle();
    expect(t.notifier.shown, ['Sam Rivera: you there?']);
    expect(t.notifier.cleared, isEmpty);

    t.core.simulateReadElsewhere(t.core.samDm);
    await tester.pumpAndSettle();
    expect(t.notifier.cleared, [t.core.samDm]);
  });

  testWidgets('a revoked device blocks the app until its data is removed', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera'); // a pushed route, covered as well

    t.core.simulateDeviceRevoked();
    await tester.pumpAndSettle();
    expect(find.text('This device was removed from your account'), findsOneWidget);
    expect(find.byKey(const ValueKey('composer')), findsNothing);

    await tester.tap(find.text('Remove local data'));
    await tester.pumpAndSettle();
    expect(await t.core.account(), isNull);
    expect(find.text('This device was removed from your account'), findsNothing);
    expect(find.text('Create an account'), findsOneWidget);
  });

  testWidgets('connect failing with DEVICE_REVOKED shows the revoked screen', (tester) async {
    final t = await pumpApp(tester, revoked: true);
    expect(find.text('This device was removed from your account'), findsOneWidget);
    await expectLater(
        t.core.connect(),
        throwsA(isA<CoreError>()
            .having((e) => e.kind, 'kind', CoreErrorKind.deviceRevoked)));

    await tester.tap(find.text('Remove local data'));
    await tester.pumpAndSettle();
    expect(find.text('Create an account'), findsOneWidget);
    expect(await t.core.conversations(), isEmpty);
  });

  testWidgets('integrity warnings show a dismissible banner in the chat', (tester) async {
    final t = await pumpApp(tester);
    await goToChats(tester);
    await tester.tap(tile('Book club'));
    await tester.pumpAndSettle();
    const text = 'The server sent inconsistent group-change information';

    t.core.simulateIntegrityWarning(t.core.family); // another chat: not shown here
    await tester.pumpAndSettle();
    expect(find.textContaining(text), findsNothing);

    t.core.simulateIntegrityWarning(t.core.bookClub);
    await tester.pumpAndSettle();
    expect(find.textContaining(text), findsOneWidget);
    // Non-blocking: the composer still works.
    await send(tester, 'hello?');
    expect(richText('hello?'), findsOneWidget);

    await tester.tap(find.text('Dismiss'));
    await tester.pumpAndSettle();
    expect(find.textContaining(text), findsNothing);
  });
}

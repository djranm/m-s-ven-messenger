import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/app/chat_controller.dart';
import 'package:msv/app/services.dart';
import 'package:msv/core/core_api.dart';
import 'package:msv/features/chat/composer.dart';

import 'helpers.dart';

Future<void> send(WidgetTester tester, String text) async {
  await tester.enterText(find.byKey(const ValueKey('composer')), text);
  await tester.tap(find.byTooltip('Send'));
  await tester.pumpAndSettle();
}

Future<void> messageMenu(WidgetTester tester, String bubbleText, String action) async {
  await tester.longPress(richText(bubbleText));
  await tester.pumpAndSettle();
  await tester.tap(find.text(action).last);
  await tester.pumpAndSettle();
}

double shakeOffset(WidgetTester tester) {
  final transform = tester.widget<Transform>(find.byKey(const ValueKey('nudge-shaker')));
  return transform.transform.getTranslation().x;
}

void main() {
  testWidgets('opening a chat shows history, markdown, emoticons and marks it read',
      (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');

    expect(richText('hey! are we still on for Friday?'), findsOneWidget);
    expect(richText('see you at 8 👍'), findsOneWidget); // (y) → 👍
    expect(richText('not yet, no spoilers!! 😛'), findsOneWidget);
    expect(find.textContaining('Sam Rivera sent you a nudge!'), findsOneWidget);
    expect(find.text('New messages'), findsOneWidget);
    expect(find.text('🎉 1'), findsOneWidget); // reaction chip
    // Reply quote of the first message inside the edited reply.
    expect(find.text('hey! are we still on for **Friday**?'), findsOneWidget);

    final conv = (await t.core.conversations()).firstWhere((c) => c.id == t.core.samDm);
    expect(conv.unread, 0);
  });

  testWidgets('send a message', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');
    await send(tester, 'hello there **friend**');

    expect(richText('hello there friend'), findsOneWidget);
    final last = (await t.core.messages(t.core.samDm)).last;
    expect(last.text, 'hello there **friend**');
    expect(last.status, MessageStatus.sent);
    expect(find.byTooltip('Sent'), findsWidgets);
  });

  testWidgets('restores a saved draft without sending it', (tester) async {
    final t = await pumpApp(tester);
    await t.core.setDraft(t.core.samDm, const Draft('saved on another device'));
    await openBuddy(tester, 'Sam Rivera');
    await tester.pumpAndSettle();
    final editor = tester.widget<TextField>(find.byKey(const ValueKey('composer')));
    expect(editor.controller!.text, 'saved on another device');
    expect((await t.core.messages(t.core.samDm)).any((m) => m.text == 'saved on another device'), isFalse);
    await tester.tap(find.byTooltip('Send'));
    await tester.pumpAndSettle();
    expect((await t.core.messages(t.core.samDm)).last.text, 'saved on another device');
    expect(await t.core.draft(t.core.samDm), isNull);
  });

  testWidgets('a synced reply draft resolves its target outside the loaded page', (tester) async {
    final t = await pumpApp(tester);
    final conv = t.core.samDm;
    final target = (await t.core.messages(conv)).first;
    for (var i = 0; i < ChatController.pageSize; i++) {
      await t.core.sendText(conv, SendText(body: 'Newer message $i'));
    }
    await tester.pumpAndSettle();
    await openBuddy(tester, 'Sam Rivera');
    final chat = tester.widget<Composer>(find.byType(Composer)).chat;
    final loaded = chat.messages.map((m) => m.id).toList();
    expect(loaded, isNot(contains(target.id)));

    await t.core.setDraft(conv, Draft('reply from another device', replyTo: target.id));
    chat.refreshDraft(); // A synced draft change while the conversation is open.
    await tester.pumpAndSettle();
    expect(find.textContaining('Replying to Sam Rivera'), findsOneWidget);
    expect(chat.messages.map((m) => m.id), orderedEquals(loaded));
    expect(chat.atLatest, isTrue);

    await tester.enterText(find.byKey(const ValueKey('composer')), 'updated synced reply');
    await tester.pump(const Duration(milliseconds: 350));
    await tester.pumpAndSettle();
    final saved = await t.core.draft(conv);
    expect(saved?.text, 'updated synced reply');
    expect(saved?.replyTo, target.id);
    await tester.tap(find.byTooltip('Send'));
    await tester.pumpAndSettle();
    final sent = (await t.core.messages(conv)).last;
    expect(sent.text, 'updated synced reply');
    expect(sent.replyTo?.messageId, target.id);
    expect(await t.core.draft(conv), isNull);
  });

  testWidgets('an unavailable reply draft is not sent without explicitly cancelling the reply',
      (tester) async {
    final t = await pumpApp(tester);
    final conv = t.core.samDm;
    final otherChatTarget = (await t.core.messages(t.core.mumDm)).first.id;
    const text = 'reply with a missing target';
    await t.core.setDraft(conv, Draft(text, replyTo: otherChatTarget));
    await openBuddy(tester, 'Sam Rivera');

    expect(find.text('Message unavailable'), findsOneWidget);
    await tester.tap(find.byTooltip('Send'));
    await tester.pumpAndSettle();
    await tester.pump(const Duration(milliseconds: 350));
    expect((await t.core.messages(conv)).any((m) => m.text == text), isFalse);
    expect((await t.core.draft(conv))?.replyTo, otherChatTarget);
    final editor = tester.widget<TextField>(find.byKey(const ValueKey('composer')));
    expect(editor.controller!.text, text);

    await tester.tap(find.byTooltip('Cancel'));
    await tester.pump(const Duration(milliseconds: 350));
    await tester.pumpAndSettle();
    expect((await t.core.draft(conv))?.text, text);
    expect((await t.core.draft(conv))?.replyTo, isNull);
    // Let the failed-send snackbar clear the send button before retrying.
    final notice = tester.widget<SnackBar>(find.byType(SnackBar));
    await tester.pump(notice.duration);
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('Send'));
    await tester.pumpAndSettle();
    final sent = (await t.core.messages(conv)).last;
    expect(sent.text, text);
    expect(sent.replyTo, isNull);
    expect(await t.core.draft(conv), isNull);
  });

  testWidgets('deleting a reply target outside the loaded page preserves the draft', (tester) async {
    final t = await pumpApp(tester);
    final conv = t.core.samDm;
    final target = (await t.core.messages(conv)).firstWhere((m) => m.sender == t.core.me);
    for (var i = 0; i < ChatController.pageSize; i++) {
      await t.core.sendText(conv, SendText(body: 'Newer message $i'));
    }
    const text = 'reply to a deleted target';
    await t.core.setDraft(conv, Draft(text, replyTo: target.id));
    await tester.pumpAndSettle();
    await openBuddy(tester, 'Sam Rivera');
    final chat = tester.widget<Composer>(find.byType(Composer)).chat;
    expect(chat.replyTo?.id, target.id);
    expect(chat.messages.any((m) => m.id == target.id), isFalse);

    await t.core.deleteForEveryone(conv, target.id);
    await tester.pumpAndSettle();
    expect(find.text('This message was deleted'), findsOneWidget);
    await tester.tap(find.byTooltip('Send'));
    await tester.pumpAndSettle();
    expect((await t.core.messages(conv)).any((m) => m.text == text), isFalse);
    await tester.pump(const Duration(milliseconds: 350));
    final saved = await t.core.draft(conv);
    expect(saved?.text, text);
    expect(saved?.replyTo, target.id);

    await t.core.deleteForMe(conv, [target.id]);
    await tester.pump(const Duration(milliseconds: 350));
    await tester.pumpAndSettle();
    expect(find.text('Message unavailable'), findsOneWidget);
    expect(chat.replyToId, target.id);
    expect((await t.core.draft(conv))?.replyTo, target.id);
  });

  testWidgets('edit own message shows "edited"', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');
    await send(tester, 'see you tomorow');
    await messageMenu(tester, 'see you tomorow', 'Edit');

    expect(find.text('Editing message'), findsOneWidget);
    await tester.enterText(find.byKey(const ValueKey('composer')), 'see you tomorrow');
    await tester.tap(find.byTooltip('Save edit'));
    await tester.pumpAndSettle();

    expect(richText('see you tomorrow'), findsOneWidget);
    expect(richText('see you tomorow'), findsNothing);
    final last = (await t.core.messages(t.core.samDm)).last;
    expect(last.edited, isTrue);
    expect(last.text, 'see you tomorrow');
    expect(find.text('edited · '), findsNWidgets(2));
  });

  testWidgets('delete for everyone and delete for me', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');

    await messageMenu(tester, 'yes 🙂 bringing the board games', 'Delete for everyone');
    await tester.tap(find.widgetWithText(FilledButton, 'Delete'));
    await tester.pumpAndSettle();
    expect(find.text('This message was deleted'), findsOneWidget);

    await messageMenu(tester, 'see you at 8 👍', 'Delete for me');
    await tester.tap(find.widgetWithText(FilledButton, 'Delete'));
    await tester.pumpAndSettle();
    expect(richText('see you at 8 👍'), findsNothing);
    final msgs = await t.core.messages(t.core.samDm);
    expect(msgs.any((m) => m.text == 'see you at 8 (y)'), isFalse);
    // Others can't be deleted for everyone.
    await tester.longPress(richText('hey! are we still on for Friday?'));
    await tester.pumpAndSettle();
    expect(find.text('Delete for everyone'), findsNothing);
    expect(find.text('Edit'), findsNothing);
  });

  testWidgets('react and un-react', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');

    await messageMenu(tester, 'see you at 8 👍', '❤️');
    expect(find.text('❤️ 1'), findsOneWidget);
    var last = (await t.core.messages(t.core.samDm)).last;
    expect(last.reactions.single.emoji, '❤️');

    await tester.tap(find.text('❤️ 1'));
    await tester.pumpAndSettle();
    expect(find.text('❤️ 1'), findsNothing);
    last = (await t.core.messages(t.core.samDm)).last;
    expect(last.reactions, isEmpty);
  });

  testWidgets('reply shows a quoted preview', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');

    // Spoilers are hidden; the text is replaced by a semantics label.
    await tester.longPress(richTextContaining('did you finish the book?'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reply'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Replying to Sam Rivera'), findsOneWidget);
    await send(tester, 'not telling');

    final last = (await t.core.messages(t.core.samDm)).last;
    expect(last.replyTo, isNotNull);
    expect(last.replyTo!.snippet, 'did you finish the book? ||the butler did it||');
    // Quote rendered inside the new bubble (plus the seeded one).
    expect(find.text('did you finish the book? ||the butler did it||'), findsOneWidget);
    expect(find.textContaining('Replying to'), findsNothing);
  });

  testWidgets('typing indicator and incoming message', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');

    t.core.simulateTyping(t.core.samDm, t.core.sam, true);
    await tester.pumpAndSettle();
    expect(find.text('Sam Rivera is typing…'), findsOneWidget);

    t.core.simulateIncomingMessage(t.core.samDm, t.core.sam, 'knock knock');
    await tester.pumpAndSettle();
    expect(find.text('Sam Rivera is typing…'), findsNothing);
    expect(richText('knock knock'), findsOneWidget);
    // Visible chat: read immediately, no notification.
    final conv = (await t.core.conversations()).firstWhere((c) => c.id == t.core.samDm);
    expect(conv.unread, 0);
    expect(t.notifier.shown, isEmpty);
  });

  testWidgets('notifications for chats that are not on screen', (tester) async {
    final t = await pumpApp(tester);
    t.core.simulateIncomingMessage(t.core.mumDm, t.core.mum, 'dinner at 6?');
    await tester.pumpAndSettle();
    expect(t.notifier.shown, ['Mum: dinner at 6?']);
    expect(t.sound.played, [SoundKind.message]);

    // Quick reply from the notification.
    final msg = (await t.core.messages(t.core.mumDm)).last;
    t.notifier.onAction!(ReplyAction(t.core.mumDm, msg.id, 'yes please'));
    await tester.pumpAndSettle();
    expect((await t.core.messages(t.core.mumDm)).last.text, 'yes please');
  });

  testWidgets('send and receive nudges', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Sam Rivera');

    await tester.tap(find.byTooltip('Send a nudge'));
    await tester.pumpAndSettle();
    expect(find.textContaining('You sent a nudge!'), findsOneWidget);

    t.core.simulateNudge(t.core.samDm, t.core.sam);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 16));
    await tester.pump(const Duration(milliseconds: 60));
    expect(shakeOffset(tester), isNot(0)); // phones shake the app content
    await tester.pumpAndSettle();
    expect(find.text('Sam Rivera sent you a nudge!'), findsOneWidget); // snackbar
    expect(t.sound.played, contains(SoundKind.nudge));
  });

  testWidgets('nudges respect reduced motion', (tester) async {
    final t = await pumpApp(tester);
    tester.platformDispatcher.accessibilityFeaturesTestValue =
        const FakeAccessibilityFeatures(disableAnimations: true);
    addTearDown(tester.platformDispatcher.clearAccessibilityFeaturesTestValue);
    await tester.pumpAndSettle();
    t.core.simulateNudge(t.core.samDm, t.core.sam);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 16));
    await tester.pump(const Duration(milliseconds: 60));
    expect(shakeOffset(tester), 0);
    await tester.pumpAndSettle();
    expect(t.sound.played, contains(SoundKind.nudge));
  });

  testWidgets('failed message can be retried', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Alex Chen');
    expect(find.text('Not sent · Retry'), findsOneWidget);
    await tester.tap(find.text('Not sent · Retry'));
    await tester.pumpAndSettle();
    expect(find.text('Not sent · Retry'), findsNothing);
    expect((await t.core.messages(t.core.alexDm)).last.status, MessageStatus.sent);
  });

  testWidgets('@mention autocomplete in groups', (tester) async {
    final t = await pumpApp(tester);
    await goToChats(tester);
    await tester.tap(find.text('Family'));
    await tester.pumpAndSettle();

    await tester.enterText(find.byKey(const ValueKey('composer')), '@Gr');
    await tester.pumpAndSettle();
    expect(find.widgetWithText(ListTile, 'Grandpa Joe'), findsOneWidget);
    await tester.tap(find.widgetWithText(ListTile, 'Grandpa Joe'));
    await tester.pumpAndSettle();
    final field = tester.widget<TextField>(find.byKey(const ValueKey('composer')));
    expect(field.controller!.text, '@Grandpa Joe ');

    await tester.enterText(find.byKey(const ValueKey('composer')), '@Grandpa Joe see you sunday');
    await tester.tap(find.byTooltip('Send'));
    await tester.pumpAndSettle();
    final last = (await t.core.messages(t.core.family)).last;
    expect(last.mentions.single.accountId, t.core.grandpa);
    expect(last.mentions.single.length, '@Grandpa Joe'.length);
  });

  testWidgets('urgent and silent send options', (tester) async {
    final t = await pumpApp(tester);
    await openBuddy(tester, 'Mum');
    await tester.tap(find.byTooltip('Send options'));
    await tester.pumpAndSettle();
    await tester.tap(find.ancestor(
        of: find.textContaining('Urgent ('), matching: find.byType(CheckedPopupMenuItem<String>)));
    await tester.pumpAndSettle();
    expect(find.widgetWithText(InputChip, 'Urgent'), findsOneWidget);
    await send(tester, 'please call');
    final last = (await t.core.messages(t.core.mumDm)).last;
    expect(last.urgent, isTrue);
    expect(find.text('Urgent '), findsOneWidget);
  });

  testWidgets('disappearing messages indicator', (tester) async {
    await pumpApp(tester);
    await goToChats(tester);
    await tester.tap(find.text('Book club'));
    await tester.pumpAndSettle();
    expect(find.text(' 1 week'), findsOneWidget);
    await send(tester, 'see you there');
    expect(find.byIcon(Icons.timer_outlined), findsWidgets);
  });
}

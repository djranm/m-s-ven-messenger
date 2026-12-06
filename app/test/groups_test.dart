import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/core/core_api.dart';

import 'helpers.dart';

Future<void> openGroupInfo(WidgetTester tester, String group) async {
  await goToChats(tester);
  await tester.tap(find.text(group));
  await tester.pumpAndSettle();
  await tester.tap(find.byTooltip('Chat options'));
  await tester.pumpAndSettle();
  await tester.tap(find.text('Group info'));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('admin: members with roles, make admin, remove, add', (tester) async {
    final t = await pumpApp(tester);
    await openGroupInfo(tester, 'Family');

    expect(find.text('Members (4)'), findsOneWidget);
    expect(find.text('Sven (you)'), findsOneWidget);
    expect(find.text('Grandpa Joe'), findsOneWidget);
    expect(find.text('Not in your contacts'), findsOneWidget);
    expect(find.text('Admin'), findsNWidgets(2));

    await tester.tap(find.byTooltip('Member options for Dad'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Make admin'));
    await tester.pumpAndSettle();
    expect(find.text('Admin'), findsNWidgets(3));
    var members = await t.core.groupMembers(t.core.family);
    expect(members.firstWhere((m) => m.accountId == t.core.dad).role, GroupRole.admin);

    await tester.tap(find.byTooltip('Member options for Grandpa Joe'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Remove from group'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Remove'));
    await tester.pumpAndSettle();
    expect(find.text('Grandpa Joe'), findsNothing);
    expect(find.text('Members (3)'), findsOneWidget);

    await tester.tap(find.widgetWithText(TextButton, 'Add'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(CheckboxListTile, 'Sam Rivera'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Add'));
    await tester.pumpAndSettle();
    expect(find.text('Members (4)'), findsOneWidget);
    members = await t.core.groupMembers(t.core.family);
    expect(members.map((m) => m.accountId), contains(t.core.sam));
  });

  testWidgets('requester sees guardian status and can stop waiting', (tester) async {
    final t = await pumpApp(tester);
    await openGroupInfo(tester, 'Family');

    t.core.simulateGroupAdmission(t.core.family,
        const GroupAdmission(token: '1', state: GroupAdmissionState.waiting));
    await tester.pumpAndSettle();
    expect(find.text('Waiting for guardian approval'), findsOneWidget);
    expect(tester.widget<TextButton>(find.widgetWithText(TextButton, 'Add')).onPressed, isNull);

    await tester.tap(find.widgetWithText(TextButton, 'Stop waiting'));
    await tester.pumpAndSettle();
    expect(find.textContaining('does not withdraw the request'), findsOneWidget);
    await tester.tap(find.widgetWithText(FilledButton, 'Stop waiting'));
    await tester.pumpAndSettle();
    expect(find.text('Waiting for guardian approval'), findsNothing);

    t.core.simulateGroupAdmission(t.core.family,
        const GroupAdmission(token: '2', state: GroupAdmissionState.denied));
    await tester.pumpAndSettle();
    expect(find.text('Guardian declined the member add'), findsOneWidget);
    expect(tester.widget<TextButton>(find.widgetWithText(TextButton, 'Add')).onPressed, isNotNull);
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(find.widgetWithText(MaterialBanner, 'Guardian declined the member add'), findsOneWidget);
    await tester.tap(find.widgetWithText(TextButton, 'Group info'));
    await tester.pumpAndSettle();
    expect(find.textContaining('This add did not take effect'), findsOneWidget);
  });

  testWidgets('admin: rename and disappearing timer', (tester) async {
    final t = await pumpApp(tester);
    await openGroupInfo(tester, 'Family');

    await tester.tap(find.byTooltip('Rename group'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).last, 'The Family');
    await tester.tap(find.widgetWithText(FilledButton, 'Save'));
    await tester.pumpAndSettle();
    expect(find.text('The Family'), findsOneWidget);

    await tester.tap(find.text('Disappearing messages'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('1 day'));
    await tester.pumpAndSettle();
    expect(find.widgetWithText(ListTile, '1 day'), findsOneWidget);
    final conv = (await t.core.conversations()).firstWhere((c) => c.id == t.core.family);
    expect(conv.title, 'The Family');
    expect(conv.disappearAfterS, 86400);
  });

  testWidgets('non-admin: no admin actions; can leave', (tester) async {
    final t = await pumpApp(tester);
    await openGroupInfo(tester, 'Book club');

    expect(find.text('Members (4)'), findsOneWidget);
    expect(find.byTooltip('Rename group'), findsNothing);
    expect(find.byTooltip('Member options for Priya'), findsNothing);
    expect(find.widgetWithText(TextButton, 'Add'), findsNothing);

    await tester.tap(find.text('Leave group'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Leave'));
    await tester.pumpAndSettle();
    expect((await t.core.conversations()).any((c) => c.id == t.core.bookClub), isFalse);
    expect(find.text('Book club'), findsNothing);
  });

  testWidgets('create a group', (tester) async {
    final t = await pumpApp(tester);
    await goToChats(tester);
    await tester.tap(find.byTooltip('New group'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('group-name')), 'Hiking');
    await tester.tap(find.widgetWithText(CheckboxListTile, 'Sam Rivera'));
    await tester.tap(find.widgetWithText(CheckboxListTile, 'Priya'));
    await tester.pumpAndSettle();
    expect(find.text('Members (2 selected)'), findsOneWidget);
    await tester.tap(find.widgetWithText(TextButton, 'Create'));
    await tester.pumpAndSettle();

    // Opens the new chat.
    expect(find.text('3 members · you are an admin'), findsOneWidget);
    final g = (await t.core.conversations()).firstWhere((c) => c.title == 'Hiking');
    expect(g.myRole, GroupRole.admin);
    expect(g.members, 3);
  });
}

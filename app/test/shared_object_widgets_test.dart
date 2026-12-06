import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/features/chat/shared_object_widgets.dart';

const _bob = SharedObjectMember(
  id: '01010101010101010101010101010101',
  displayName: 'Bob',
);
const _alice = SharedObjectMember(
  id: '02020202020202020202020202020202',
  displayName: 'Alice',
);
const _due = 1851804444000;

Finder _field(String label) => find.byWidgetPredicate(
  (widget) => widget is InputDecorator && widget.decoration.labelText == label,
);

Future<void> _enter(WidgetTester tester, String label, String text) =>
    tester.enterText(
      find
          .descendant(of: _field(label), matching: find.byType(EditableText))
          .first,
      text,
    );

Future<void> _tap(WidgetTester tester, String label) async {
  final target = find.text(label).last;
  await tester.ensureVisible(target);
  await tester.tap(target);
  await tester.pumpAndSettle();
}

Future<void> _tooltip(WidgetTester tester, String tooltip) async {
  await tester.tap(find.byTooltip(tooltip));
  await tester.pumpAndSettle();
}

Future<void> _openPicker(
  WidgetTester tester,
  String kind,
  SharedObjectCreateCallback create,
) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: Builder(
          builder: (context) => TextButton(
            onPressed: () => showSharedObjectCreatePicker(
              context,
              onCreate: create,
              members: const [_bob],
            ),
            child: const Text('Picker'),
          ),
        ),
      ),
    ),
  );
  await _tap(tester, 'Picker');
  expect(find.text('Create shared object'), findsOneWidget);
  for (final label in ['Note', 'Checklist', 'Reminder', 'Poll']) {
    expect(find.text(label), findsOneWidget);
  }
  await _tap(tester, kind);
}

Future<void> _card(
  WidgetTester tester,
  SharedObjectView view,
  SharedObjectEditCallback? edit, {
  String? viewerId,
  bool canClosePoll = false,
}) => tester.pumpWidget(
  MaterialApp(
    home: Scaffold(
      body: SingleChildScrollView(
        child: SharedObjectCard(
          key: const ValueKey('object-id'),
          view: view,
          onEdit: edit,
          viewerId: viewerId,
          canClosePoll: canClosePoll,
          members: const [_bob, _alice],
        ),
      ),
    ),
  ),
);

void main() {
  testWidgets('creates a note and validates UTF-8 byte limits', (tester) async {
    final created = <SharedObjectInit>[];
    await _openPicker(tester, 'Note', (init) async {
      created.add(init);
    });
    await _tap(tester, 'Share');
    expect(find.text('Required'), findsOneWidget);
    await _enter(tester, 'Title', '🙂' * 65);
    await _tap(tester, 'Share');
    expect(find.textContaining('limit: 256 bytes'), findsOneWidget);
    await _enter(tester, 'Title', '  Road trip  ');
    await _enter(tester, 'Note text', '  Keep my spacing.\n');
    await _tap(tester, 'Share');
    final note = created.single as SharedNoteInit;
    expect(note.title, 'Road trip');
    expect(note.text, '  Keep my spacing.\n');
    expect(find.text('Create note'), findsNothing);
  });

  testWidgets('creates a checklist with a unique stable ID for each item', (
    tester,
  ) async {
    final created = <SharedObjectInit>[];
    await _openPicker(tester, 'Checklist', (init) async {
      created.add(init);
    });
    await _enter(tester, 'Title', 'Supplies');
    for (final name in ['Bread', 'Water']) {
      await _tap(tester, 'Add item');
      await _enter(tester, 'Item text', name);
      if (name == 'Bread') {
        await _tap(tester, 'Unassigned');
        await _tap(tester, 'Bob');
      }
      await _tap(tester, 'Save');
    }
    await _tap(tester, 'Share');
    final checklist = created.single as SharedChecklistInit;
    expect(checklist.title, 'Supplies');
    expect(checklist.items.map((i) => i.text), ['Bread', 'Water']);
    expect(checklist.items.first.assigneeId, _bob.id);
    expect(checklist.items.last.assigneeId, isNull);
    expect(checklist.items.map((i) => i.id).toSet(), hasLength(2));
    expect(checklist.items.first.id, matches(r'^[0-9a-f]{12}7[0-9a-f]{19}$'));
  });

  testWidgets('requires reminder date and emits local date/time in epoch ms', (
    tester,
  ) async {
    final created = <SharedObjectInit>[];
    await _openPicker(tester, 'Reminder', (init) async {
      created.add(init);
    });
    await _enter(tester, 'Title', 'Pick up parcel');
    await _enter(tester, 'Details', 'Bring ID');
    await _tap(tester, 'Share');
    expect(created, isEmpty);
    expect(find.text('Choose a due date and time.'), findsOneWidget);
    await _tap(tester, 'Set due date');
    expect(find.byType(DatePickerDialog), findsOneWidget);
    await _tap(tester, 'OK');
    expect(find.byType(TimePickerDialog), findsOneWidget);
    await _tap(tester, 'OK');
    await _tap(tester, 'Share');
    final reminder = created.single as SharedReminderInit;
    expect(reminder.title, 'Pick up parcel');
    expect(reminder.details, 'Bring ID');
    final delta = DateTime.now().difference(
      DateTime.fromMillisecondsSinceEpoch(reminder.dueAtMs),
    );
    expect(delta.inMinutes.abs(), lessThanOrEqualTo(1));
  });

  testWidgets('rejects duplicate poll choices and shares voting policies', (
    tester,
  ) async {
    final created = <SharedObjectInit>[];
    await _openPicker(tester, 'Poll', (init) async {
      created.add(init);
    });
    await _enter(tester, 'Question', 'Where should we eat?');
    await _enter(tester, 'Option 1', 'Tacos');
    await _enter(tester, 'Option 2', '  Tacos');
    await _tap(tester, 'Share');
    expect(created, isEmpty);
    expect(find.text('Use distinct poll options.'), findsOneWidget);
    await _enter(tester, 'Option 2', 'Ramen');
    await _tap(tester, 'Allow multiple choices');
    await _tap(tester, 'Hide results until close');
    await _tap(tester, 'Share');
    final poll = created.single as SharedPollInit;
    expect(poll.options, ['Tacos', 'Ramen']);
    expect(poll.multiple, isTrue);
    expect(poll.hideResultsUntilClose, isTrue);
  });

  testWidgets('note edits produce one Unicode scalar splice', (tester) async {
    final edits = <SharedObjectEdit>[];
    await _card(tester, const SharedNoteView(title: 'Trip', text: '🇺🇳a😀z'), (
      edit,
    ) async {
      edits.add(edit);
    });
    await _tap(tester, 'Edit note');
    await _enter(tester, 'Note text', '🇺🇳a界z');
    await _tap(tester, 'Save');
    final edit = edits.single as SharedNoteSplice;
    expect(edit.start, 3);
    expect(edit.delete, 1);
    expect(edit.insert, '界');
  });

  testWidgets('an updated note blocks a stale positional edit', (tester) async {
    final edits = <SharedObjectEdit>[];
    Future<void> edit(SharedObjectEdit edit) async {
      edits.add(edit);
    }

    await _card(tester, const SharedNoteView(title: 'Trip', text: 'old'), edit);
    await _tap(tester, 'Edit note');
    await _enter(tester, 'Note text', 'my draft');
    await _card(
      tester,
      const SharedNoteView(title: 'Trip', text: 'remote edit'),
      edit,
    );
    await _tap(tester, 'Save');
    expect(edits, isEmpty);
    expect(
      find.textContaining('note changed while you were editing'),
      findsOneWidget,
    );
    expect(find.text('my draft'), findsOneWidget);
  });

  testWidgets(
    'checklist edits target stable IDs and explicitly clear metadata',
    (tester) async {
      final edits = <SharedObjectEdit>[];
      await _card(
        tester,
        SharedChecklistView(
          title: 'Trip',
          items: [
            const SharedChecklistItem(
              id: 'item-1',
              text: 'Tent',
              dueAtMs: _due,
            ),
            SharedChecklistItem(
              id: 'item-2',
              text: 'Tent',
              dueAtMs: _due,
              assigneeId: _bob.id,
            ),
          ],
        ),
        (edit) async {
          edits.add(edit);
        },
      );
      expect(find.text('Assigned to Bob'), findsOneWidget);
      final row = find.byKey(const ValueKey('item-2'));
      await tester.tap(
        find.descendant(of: row, matching: find.byType(Checkbox)),
      );
      await tester.pumpAndSettle();
      final check = edits.removeLast() as SharedChecklistUpdate;
      expect(check.id, 'item-2');
      expect(check.checked, isTrue);
      await tester.tap(
        find.descendant(of: row, matching: find.byTooltip('Item actions')),
      );
      await tester.pumpAndSettle();
      await _tap(tester, 'Edit item');
      await _tap(tester, 'Bob');
      await _tap(tester, 'Unassigned');
      await _tooltip(tester, 'Clear due date');
      await _tap(tester, 'Save');
      final metadata = edits.single as SharedChecklistUpdate;
      expect(metadata.id, 'item-2');
      expect(metadata.text, isNull);
      expect(metadata.checked, isNull);
      expect(metadata.clearAssignee, isTrue);
      expect(metadata.clearDue, isTrue);
    },
  );

  testWidgets('reminder completion waits on core and failure is retryable', (
    tester,
  ) async {
    final pending = Completer<void>();
    final edits = <SharedObjectEdit>[];
    await _card(
      tester,
      const SharedReminderView(
        title: 'Parcel',
        details: 'Bring ID',
        dueAtMs: _due,
        completed: false,
      ),
      (edit) {
        edits.add(edit);
        return pending.future;
      },
    );
    await tester.tap(find.text('Mark complete'));
    await tester.pump();
    expect(find.byType(LinearProgressIndicator), findsOneWidget);
    expect(
      (tester.widget(
        find.widgetWithText(TextButton, 'Mark complete'),
      ) as TextButton).onPressed,
      isNull,
    );
    expect((edits.single as SharedReminderUpdate).completed, isTrue);
    pending.completeError(StateError('core rejected'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Could not save the change'), findsOneWidget);
    expect(find.text('Open reminder'), findsOneWidget);
  });

  testWidgets(
    'hidden results stay hidden until close; creator controls closing',
    (tester) async {
      final edits = <SharedObjectEdit>[];
      Future<void> edit(SharedObjectEdit edit) async {
        edits.add(edit);
      }

      SharedPollView poll({bool closed = false}) => SharedPollView(
        question: 'Lunch?',
        options: ['Tacos', 'Ramen'],
        multiple: false,
        hideResultsUntilClose: true,
        closed: closed,
        creatorId: _alice.id,
        ballots: [
          SharedPollBallot(author: _bob.id, choices: [0]),
        ],
      );
      await _card(tester, poll(), edit, viewerId: _bob.id);
      expect(find.text('Votes are signed and not anonymous.'), findsOneWidget);
      expect(
        find.text('Results will be shown after the poll closes.'),
        findsOneWidget,
      );
      expect(find.textContaining('1 vote'), findsNothing);
      expect(find.text('Show voters'), findsNothing);
      expect(find.text('Close poll'), findsNothing);
      await _tap(tester, 'Ramen');
      await _tap(tester, 'Vote');
      expect((edits.removeLast() as SharedVote).choices, [1]);
      await _tap(tester, 'Withdraw vote');
      expect((edits.removeLast() as SharedVote).choices, isEmpty);
      await _card(tester, poll(), edit, viewerId: _alice.id);
      await _tap(tester, 'Close poll');
      expect(find.text('Close poll?'), findsOneWidget);
      await _tap(tester, 'Close poll');
      expect(edits.single, isA<SharedClosePoll>());
      await _card(tester, poll(closed: true), edit, viewerId: _alice.id);
      expect(find.text('Vote'), findsNothing);
      expect(find.text('Close poll'), findsNothing);
      expect(find.text('Tacos · 1 vote'), findsOneWidget);
      await _tap(tester, 'Show voters');
      expect(find.text('Signed voters'), findsOneWidget);
      expect(find.text('Bob'), findsOneWidget);
    },
  );

  testWidgets('multiple-choice poll saves sorted zero-based option indices', (
    tester,
  ) async {
    final edits = <SharedObjectEdit>[];
    await _card(
      tester,
      SharedPollView(
        question: 'Lunch?',
        options: ['Tacos', 'Ramen', 'Curry'],
        multiple: true,
        hideResultsUntilClose: false,
        closed: false,
        ballots: [],
      ),
      (edit) async {
        edits.add(edit);
      },
    );
    await _tap(tester, 'Curry · 0 votes');
    await _tap(tester, 'Tacos · 0 votes');
    await _tap(tester, 'Vote');
    expect((edits.single as SharedVote).choices, [0, 2]);
  });
}

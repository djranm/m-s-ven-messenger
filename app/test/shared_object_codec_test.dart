import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:msv/features/chat/shared_object_codec.dart';
import 'package:msv/features/chat/shared_object_widgets.dart';

const _item = '01010101010101010101010101010101';
const _account = '02020202020202020202020202020202';
final _itemBytes = List.filled(16, 1);
final _accountBytes = List.filled(16, 2);

void main() {
  test('encodes every object init using the Rust enum shape', () {
    final cases = <SharedObjectInit, Object>{
      const SharedNoteInit(title: 'Note', text: '😀'): {
        'note': {'title': 'Note', 'text': '😀'},
      },
      SharedChecklistInit(
        title: 'List',
        items: const [
          SharedChecklistItem(
            id: _item,
            text: 'Tent',
            checked: true,
            assigneeId: _account,
            dueAtMs: 10,
          ),
        ],
      ): {
        'checklist': {
          'title': 'List',
          'items': [
            {
              'id': _itemBytes,
              'text': 'Tent',
              'checked': true,
              'assignee_id': _accountBytes,
              'due_at_ms': 10,
            },
          ],
        },
      },
      const SharedReminderInit(title: 'Reminder', details: '', dueAtMs: 2): {
        'reminder': {'title': 'Reminder', 'details': '', 'due_at_ms': 2},
      },
      SharedPollInit(
        question: 'Poll?',
        options: ['Yes', 'No'],
        multiple: false,
        hideResultsUntilClose: true,
      ): {
        'poll': {
          'question': 'Poll?',
          'options': ['Yes', 'No'],
          'multiple': false,
          'hide_results_until_close': true,
        },
      },
    };
    for (final entry in cases.entries) {
      expect(jsonDecode(encodeSharedObjectInit(entry.key)), entry.value);
    }
  });

  test('encodes every edit, including metadata clear and unit close', () {
    final cases = <SharedObjectEdit, Object>{
      const SharedRename(title: 'new'): {
        'rename': {'title': 'new'},
      },
      const SharedNoteSplice(start: 1, delete: 2, insert: '😀'): {
        'note_splice': {'start': 1, 'delete': 2, 'insert': '😀'},
      },
      const SharedChecklistAdd(
        item: SharedChecklistItem(id: _item, text: 'Tent'),
      ): {
        'checklist_add': {
          'item': {'id': _itemBytes, 'text': 'Tent', 'checked': false},
        },
      },
      const SharedChecklistUpdate(
        id: _item,
        assigneeId: _account,
        clearDue: true,
        checked: false,
      ): {
        'checklist_update': {
          'id': _itemBytes,
          'checked': false,
          'assignee_id': _accountBytes,
          'clear_due': true,
        },
      },
      const SharedChecklistUpdate(
        id: _item,
        clearAssignee: true,
        dueAtMs: 39,
      ): {
        'checklist_update': {
          'id': _itemBytes,
          'clear_assignee': true,
          'due_at_ms': 39,
        },
      },
      const SharedChecklistRemove(id: _item): {
        'checklist_remove': {'id': _itemBytes},
      },
      const SharedReminderUpdate(completed: false, details: ''): {
        'reminder_update': {'details': '', 'completed': false},
      },
      SharedVote(choices: []): {
        'vote': {'choices': []},
      },
      const SharedClosePoll(): 'close_poll',
    };
    for (final entry in cases.entries) {
      expect(jsonDecode(encodeSharedObjectEdit(entry.key)), entry.value);
    }
  });

  test('decodes typed views and accepts older items without metadata', () {
    final note = decodeSharedObjectView(
      '{"note":{"title":"Note","text":"Body"}}',
    ) as SharedNoteView;
    expect(note.text, 'Body');
    final reminder = decodeSharedObjectView(
      '''{"reminder":{"title":"Parcel","details":"","due_at_ms":42,"completed":false}}''',
    ) as SharedReminderView;
    expect(reminder.dueAtMs, 42);
    expect(reminder.completed, isFalse);
    final checklist = decodeSharedObjectView(
      jsonEncode({
        'checklist': {
          'title': 'List',
          'items': [
            {'id': _itemBytes, 'text': 'Water', 'checked': false},
            {
              'id': _accountBytes,
              'text': 'Bread',
              'checked': true,
              'assignee_id': _itemBytes,
              'due_at_ms': 5,
            },
          ],
        },
      }),
    ) as SharedChecklistView;
    expect(checklist.items.first.id, _item);
    expect(checklist.items.first.assigneeId, isNull);
    expect(checklist.items.last.assigneeId, _item);
    expect(checklist.items.last.dueAtMs, 5);
  });

  test('decodes ballot authors only once hidden results are visible', () {
    SharedPollView decode(bool closed) => decodeSharedObjectView(
      jsonEncode({
        'poll': {
          'question': 'Lunch?',
          'options': ['Tacos', 'Soup'],
          'multiple': false,
          'hide_results_until_close': true,
          'closed': closed,
          'ballots': [
            {
              'author': _accountBytes,
              'choices': [1],
            },
          ],
        },
      }),
    ) as SharedPollView;
    expect(decode(false).ballots, isNull);
    expect(decode(true).ballots?.single.author, _account);
    expect(decode(true).ballots?.single.choices, [1]);
  });

  test('invalid shape or ID has a format error', () {
    expect(() => decodeSharedObjectView('[]'), throwsFormatException);
    expect(
      () => decodeSharedObjectView(
        '''{"checklist":{"title":"Trip","items":[{"id":[3],"text":"Bread","checked":false}]}}''',
      ),
      throwsFormatException,
    );
    expect(
      () =>
          encodeSharedObjectEdit(const SharedChecklistRemove(id: 'malformed')),
      throwsFormatException,
    );
  });
}

import 'dart:convert';

import 'shared_object_widgets.dart';

/// Encodes the same externally tagged enum as Rust's `SharedObjectInit`.
String encodeSharedObjectInit(SharedObjectInit init) =>
    jsonEncode(switch (init) {
      SharedNoteInit() => {
        'note': {'title': init.title, 'text': init.text},
      },
      SharedChecklistInit() => {
        'checklist': {
          'title': init.title,
          'items': init.items.map(_encodeItem).toList(),
        },
      },
      SharedReminderInit() => {
        'reminder': {
          'title': init.title,
          'details': init.details,
          'due_at_ms': init.dueAtMs,
        },
      },
      SharedPollInit() => {
        'poll': {
          'question': init.question,
          'options': init.options,
          'multiple': init.multiple,
          'hide_results_until_close': init.hideResultsUntilClose,
        },
      },
    });

/// Server/core operations remain in charge of signing edits and merging them.
String encodeSharedObjectEdit(SharedObjectEdit edit) =>
    jsonEncode(switch (edit) {
      SharedRename() => {
        'rename': {'title': edit.title},
      },
      SharedNoteSplice() => {
        'note_splice': {
          'start': edit.start,
          'delete': edit.delete,
          'insert': edit.insert,
        },
      },
      SharedChecklistAdd() => {
        'checklist_add': {'item': _encodeItem(edit.item)},
      },
      SharedChecklistUpdate() => {
        'checklist_update': {
          'id': _encodeId(edit.id),
          if (edit.text != null) 'text': edit.text,
          if (edit.checked != null) 'checked': edit.checked,
          if (edit.assigneeId case final id?) 'assignee_id': _encodeId(id),
          if (edit.clearAssignee) 'clear_assignee': true,
          if (edit.dueAtMs != null) 'due_at_ms': edit.dueAtMs,
          if (edit.clearDue) 'clear_due': true,
        },
      },
      SharedChecklistRemove() => {
        'checklist_remove': {'id': _encodeId(edit.id)},
      },
      SharedReminderUpdate() => {
        'reminder_update': {
          if (edit.details != null) 'details': edit.details,
          if (edit.dueAtMs != null) 'due_at_ms': edit.dueAtMs,
          if (edit.completed != null) 'completed': edit.completed,
        },
      },
      SharedVote() => {
        'vote': {'choices': edit.choices},
      },
      SharedClosePoll() => 'close_poll',
    });

/// Decodes a materialized `SharedObjectView`, not a signed change/snapshot.
SharedObjectView decodeSharedObjectView(String json) {
  final decoded = jsonDecode(json);
  if (decoded is! Map<String, Object?> || decoded.length != 1) {
    throw const FormatException('Expected a tagged shared object view');
  }
  final tag = decoded.keys.single;
  final view = _fields(decoded.values.single);
  return switch (tag) {
    'note' => SharedNoteView(
      title: _field(view, 'title'),
      text: _field(view, 'text'),
    ),
    'checklist' => SharedChecklistView(
      title: _field(view, 'title'),
      items: _field<List<Object?>>(view, 'items').map(_decodeItem).toList(),
    ),
    'reminder' => SharedReminderView(
      title: _field(view, 'title'),
      details: _field(view, 'details'),
      dueAtMs: _field(view, 'due_at_ms'),
      completed: _field(view, 'completed'),
    ),
    'poll' => _decodePoll(view),
    _ => throw const FormatException('Unknown shared object view tag'),
  };
}

Map<String, Object?> _encodeItem(SharedChecklistItem item) => {
  'id': _encodeId(item.id),
  'text': item.text,
  'checked': item.checked,
  if (item.assigneeId case final id?) 'assignee_id': _encodeId(id),
  if (item.dueAtMs != null) 'due_at_ms': item.dueAtMs,
};

SharedChecklistItem _decodeItem(Object? value) {
  final item = _fields(value);
  return SharedChecklistItem(
    id: _decodeId(item['id']),
    text: _field(item, 'text'),
    checked: _field(item, 'checked'),
    assigneeId: _optionalId(item['assignee_id']),
    dueAtMs: _field<int?>(item, 'due_at_ms'),
  );
}

SharedPollView _decodePoll(Map<String, Object?> view) {
  final hidden = _field<bool>(view, 'hide_results_until_close');
  final closed = _field<bool>(view, 'closed');
  final results = hidden && !closed
      ? null
      : _field<List<Object?>?>(view, 'ballots');
  return SharedPollView(
    question: _field(view, 'question'),
    options: _typedList<String>(view, 'options'),
    multiple: _field(view, 'multiple'),
    hideResultsUntilClose: hidden,
    closed: closed,
    creatorId: _optionalId(view['creator_id']),
    ballots: results?.map((value) {
      final ballot = _fields(value);
      return SharedPollBallot(
        author: _decodeId(ballot['author']),
        choices: _typedList<int>(ballot, 'choices'),
      );
    }).toList(),
  );
}

Map<String, Object?> _fields(Object? value) {
  if (value is Map<String, Object?>) return value;
  throw const FormatException('Expected shared object fields');
}

T _field<T>(Map<String, Object?> fields, String name) {
  final value = fields[name];
  if (value is T) return value;
  throw FormatException('Invalid shared object field: $name');
}

List<T> _typedList<T>(Map<String, Object?> fields, String name) =>
    _field<List<Object?>>(fields, name).map((value) {
      if (value is T) return value;
      throw FormatException('Invalid shared object list: $name');
    }).toList();

final _hexId = RegExp(r'^[0-9a-f]{32}$');

List<int> _encodeId(String id) {
  if (!_hexId.hasMatch(id)) {
    throw const FormatException('Invalid shared object ID');
  }
  return [
    for (var i = 0; i < id.length; i += 2)
      int.parse(id.substring(i, i + 2), radix: 16),
  ];
}

String? _optionalId(Object? value) => value == null ? null : _decodeId(value);

String _decodeId(Object? value) {
  if (value is! List<Object?> ||
      value.length != 16 ||
      value.any((b) => b is! int || b < 0 || b > 255)) {
    throw const FormatException('Invalid shared object ID bytes');
  }
  return value
      .cast<int>()
      .map((byte) => byte.toRadixString(16).padLeft(2, '0'))
      .join();
}

import 'dart:convert';
import 'dart:math';

import 'package:material_ui/material_ui.dart';

import '../../l10n/l10n.dart';

// Core IDs are lowercase, unhyphenated hex. Times are Unix milliseconds.
class SharedObjectMember {
  const SharedObjectMember({required this.id, required this.displayName});

  final String id;
  final String displayName;
}

class SharedChecklistItem {
  const SharedChecklistItem({
    required this.id,
    required this.text,
    this.checked = false,
    this.assigneeId,
    this.dueAtMs,
  });

  final String id;
  final String text;
  final bool checked;
  final String? assigneeId;
  final int? dueAtMs;
}

class SharedPollBallot {
  SharedPollBallot({required this.author, required List<int> choices})
    : choices = List.unmodifiable(choices);

  final String author;
  final List<int> choices;
}

sealed class SharedObjectInit {
  const SharedObjectInit();
}

final class SharedNoteInit extends SharedObjectInit {
  const SharedNoteInit({required this.title, required this.text});

  final String title;
  final String text;
}

final class SharedChecklistInit extends SharedObjectInit {
  SharedChecklistInit({
    required this.title,
    required List<SharedChecklistItem> items,
  }) : items = List.unmodifiable(items);

  final String title;
  final List<SharedChecklistItem> items;
}

final class SharedReminderInit extends SharedObjectInit {
  const SharedReminderInit({
    required this.title,
    required this.details,
    required this.dueAtMs,
  });

  final String title;
  final String details;
  final int dueAtMs;
}

final class SharedPollInit extends SharedObjectInit {
  SharedPollInit({
    required this.question,
    required List<String> options,
    required this.multiple,
    required this.hideResultsUntilClose,
  }) : options = List.unmodifiable(options);

  final String question;
  final List<String> options;
  final bool multiple;
  final bool hideResultsUntilClose;
}

sealed class SharedObjectEdit {
  const SharedObjectEdit();
}

final class SharedRename extends SharedObjectEdit {
  const SharedRename({required this.title});

  final String title;
}

final class SharedNoteSplice extends SharedObjectEdit {
  const SharedNoteSplice({
    required this.start,
    required this.delete,
    required this.insert,
  });

  /// Offsets and lengths count Unicode scalar values, not Dart UTF-16 code units.
  final int start;
  final int delete;
  final String insert;
}

final class SharedChecklistAdd extends SharedObjectEdit {
  const SharedChecklistAdd({required this.item});

  final SharedChecklistItem item;
}

final class SharedChecklistUpdate extends SharedObjectEdit {
  const SharedChecklistUpdate({
    required this.id,
    this.text,
    this.checked,
    this.assigneeId,
    this.clearAssignee = false,
    this.dueAtMs,
    this.clearDue = false,
  }) : assert(assigneeId == null || !clearAssignee),
       assert(dueAtMs == null || !clearDue);

  final String id;
  final String? text;
  final bool? checked;
  // A null field and false clear flag mean no change.
  final String? assigneeId;
  final bool clearAssignee;
  final int? dueAtMs;
  final bool clearDue;
}

final class SharedChecklistRemove extends SharedObjectEdit {
  const SharedChecklistRemove({required this.id});

  final String id;
}

final class SharedReminderUpdate extends SharedObjectEdit {
  const SharedReminderUpdate({this.details, this.dueAtMs, this.completed});

  final String? details;
  final int? dueAtMs;
  final bool? completed;
}

final class SharedVote extends SharedObjectEdit {
  SharedVote({required List<int> choices})
    : choices = List.unmodifiable(choices);

  /// Zero-based option indices. Empty retracts the caller's own ballot.
  final List<int> choices;
}

final class SharedClosePoll extends SharedObjectEdit {
  const SharedClosePoll();
}

sealed class SharedObjectView {
  const SharedObjectView();

  String get title;
}

final class SharedNoteView extends SharedObjectView {
  const SharedNoteView({required this.title, required this.text});

  @override
  final String title;
  final String text;
}

final class SharedChecklistView extends SharedObjectView {
  SharedChecklistView({
    required this.title,
    required List<SharedChecklistItem> items,
  }) : items = List.unmodifiable(items);

  @override
  final String title;
  final List<SharedChecklistItem> items;
}

final class SharedReminderView extends SharedObjectView {
  const SharedReminderView({
    required this.title,
    required this.details,
    required this.dueAtMs,
    required this.completed,
  });

  @override
  final String title;
  final String details;
  final int dueAtMs;
  final bool completed;
}

final class SharedPollView extends SharedObjectView {
  SharedPollView({
    required this.question,
    required List<String> options,
    required this.multiple,
    required this.hideResultsUntilClose,
    required this.closed,
    this.creatorId,
    List<SharedPollBallot>? ballots,
  }) : options = List.unmodifiable(options),
       ballots = ballots == null ? null : List.unmodifiable(ballots);

  final String question;
  @override
  String get title => question;

  final List<String> options;
  final bool multiple;
  final bool hideResultsUntilClose;
  final bool closed;
  final String? creatorId;
  // Null until close for hidden-result polls. This is presentation, not secrecy.
  final List<SharedPollBallot>? ballots;
}

typedef SharedObjectCreateCallback = Future<void> Function(
  SharedObjectInit init,
);
typedef SharedObjectEditCallback = Future<void> Function(SharedObjectEdit edit);

const _titleBytes = 256;
const _noteBytes = 16 * 1024;
const _itemBytes = 512;
const _detailsBytes = 4096;
const _maxItems = 128;
const _maxOptions = 16;
const _maxDueAtMs = 253402300799999;

// Shape and limits mirror the Rust contract; the core remains authoritative.
enum _Kind {
  note('Note', 'Collaborate on text', Icons.description_outlined),
  checklist('Checklist', 'Track shared tasks', Icons.checklist),
  reminder('Reminder', 'Set a shared due date', Icons.notifications_outlined),
  poll('Poll', 'Ask the chat to vote', Icons.poll_outlined);

  const _Kind(this.label, this.description, this.icon);

  final String label;
  final String description;
  final IconData icon;
}

Future<void> showSharedObjectCreatePicker(
  BuildContext context, {
  required SharedObjectCreateCallback onCreate,
  List<SharedObjectMember> members = const [],
}) async {
  final kind = await showModalBottomSheet<_Kind>(
    context: context,
    builder: (context) => SafeArea(
      child: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const ListTile(title: Text('Create shared object')),
            for (final kind in _Kind.values)
              ListTile(
                leading: Icon(kind.icon),
                title: Text(kind.label),
                subtitle: Text(kind.description),
                onTap: () => Navigator.of(context).pop(kind),
              ),
          ],
        ),
      ),
    ),
  );
  if (kind == null || !context.mounted) return;
  await showDialog<void>(
    context: context,
    barrierDismissible: false,
    builder: (_) =>
        _CreateDialog(kind: kind, members: members, onCreate: onCreate),
  );
}

/// Render the latest core view. Key by object ID and bind [onEdit] to that object.
/// A null callback leaves the card read-only. [canClosePoll] must come from
/// trusted creator metadata; the core also enforces permission when editing.
class SharedObjectCard extends StatefulWidget {
  const SharedObjectCard({
    super.key,
    required this.view,
    this.onEdit,
    this.viewerId,
    this.canClosePoll = false,
    this.members = const [],
  });

  final SharedObjectView view;
  final SharedObjectEditCallback? onEdit;
  final String? viewerId;
  final bool canClosePoll;
  final List<SharedObjectMember> members;

  @override
  State<SharedObjectCard> createState() => _SharedObjectCardState();
}

class _SharedObjectCardState extends State<SharedObjectCard> {
  bool _busy = false;
  bool _expanded = false;
  String? _error;

  bool get _editable => !_busy && widget.onEdit != null;

  Future<void> _send(SharedObjectEdit edit) async {
    final callback = mounted ? widget.onEdit : null;
    if (callback == null) {
      throw const _FormIssue('This object is no longer editable.');
    }
    await callback(edit);
  }

  Future<bool> _apply(SharedObjectEdit edit) async {
    if (!_editable) return false;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await _send(edit);
      return true;
    } catch (_) {
      if (mounted) {
        setState(() => _error = 'Could not save the change. Please try again.');
      }
      return false;
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _rename() async {
    final original = widget.view.title;
    var title = original;
    await _showForm<SharedObjectEdit>(
      context,
      title: 'Rename',
      child: _input(
        'Title',
        original,
        (value) => title = value,
        maxBytes: _titleBytes,
      ),
      read: () {
        final current = widget.view.title;
        if (title == original || title == current) return null;
        if (current != original) {
          throw const _FormIssue('The title changed. Reopen to edit it.');
        }
        return SharedRename(title: title);
      },
      submit: _send,
    );
  }

  Future<void> _editNote(SharedNoteView note) async {
    var text = note.text;
    await _showForm<SharedObjectEdit>(
      context,
      title: 'Edit note',
      child: _input(
        'Note text',
        note.text,
        (value) => text = value,
        maxBytes: max(_noteBytes, utf8.encode(note.text).length),
        label: false,
        lines: 7,
      ),
      read: () {
        if (text == note.text) return null;
        final current = widget.view;
        if (current is! SharedNoteView || current.text != note.text) {
          throw const _FormIssue(
            'The note changed while you were editing. Copy your edits and reopen the note to apply them.',
          );
        }
        final splice = _noteSplice(note.text, text);
        if (utf8.encode(splice.insert).length > _noteBytes) {
          throw const _FormIssue(
            'Too much text changed at once. Try a smaller edit.',
          );
        }
        return splice;
      },
      submit: _send,
    );
  }

  Future<void> _editItem([SharedChecklistItem? item]) async {
    await _showItemForm(context, widget.members, item, (next) async {
      if (item == null) {
        await _send(SharedChecklistAdd(item: next));
        return;
      }
      final changedAssignee = item.assigneeId != next.assigneeId;
      final changedDue = item.dueAtMs != next.dueAtMs;
      final text = item.text == next.text ? null : next.text;
      if (text == null && !changedAssignee && !changedDue) return;
      final current = widget.view;
      if (current is! SharedChecklistView ||
          !current.items.any((i) => i.id == item.id)) {
        throw const _FormIssue('This item was removed from the checklist.');
      }
      await _send(
        SharedChecklistUpdate(
          id: item.id,
          text: text,
          assigneeId: changedAssignee ? next.assigneeId : null,
          clearAssignee: changedAssignee && next.assigneeId == null,
          dueAtMs: changedDue ? next.dueAtMs : null,
          clearDue: changedDue && next.dueAtMs == null,
        ),
      );
    });
  }

  Future<void> _removeItem(SharedChecklistItem item) async {
    final confirmed = await _confirm(
      context,
      'Remove checklist item?',
      'Everyone in this chat will see the item removed.',
      'Remove',
    );
    if (confirmed && mounted) await _apply(SharedChecklistRemove(id: item.id));
  }

  Future<void> _editReminder(SharedReminderView reminder) async {
    var details = reminder.details;
    var due = reminder.dueAtMs;
    await _showForm<SharedObjectEdit>(
      context,
      title: 'Edit reminder',
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          _input(
            'Details',
            details,
            (value) => details = value,
            maxBytes: _detailsBytes,
            label: false,
            lines: 3,
          ),
          _DueField(
            initialValue: due,
            requiredDate: true,
            onChanged: (value) => due = value!,
          ),
        ],
      ),
      read: () {
        final changedDetails = details == reminder.details ? null : details;
        final changedDue = due == reminder.dueAtMs ? null : due;
        if (changedDetails == null && changedDue == null) return null;
        return SharedReminderUpdate(
          details: changedDetails,
          dueAtMs: changedDue,
        );
      },
      submit: _send,
    );
  }

  Future<void> _closePoll() async {
    final confirmed = await _confirm(
      context,
      'Close poll?',
      'Voting will end and the results will be final.',
      'Close poll',
    );
    if (confirmed && mounted) await _apply(const SharedClosePoll());
  }

  @override
  Widget build(BuildContext context) {
    final view = widget.view;
    final kind = switch (view) {
      SharedNoteView() => _Kind.note,
      SharedChecklistView() => _Kind.checklist,
      SharedReminderView() => _Kind.reminder,
      SharedPollView() => _Kind.poll,
    };
    final body = switch (view) {
      SharedNoteView() => _note(view),
      SharedChecklistView() => _checklist(view),
      SharedReminderView() => _reminder(view),
      SharedPollView() => _PollContent(
        key: ValueKey(widget.viewerId),
        poll: view,
        viewerId: widget.viewerId,
        members: widget.members,
        onVote: _editable
            ? (choices) => _apply(SharedVote(choices: choices))
            : null,
        onClose:
            _editable &&
                (widget.canClosePoll ||
                    (view.creatorId != null &&
                        view.creatorId == widget.viewerId))
            ? _closePoll
            : null,
      ),
    };
    final theme = Theme.of(context);
    return SizedBox(
      width: 360,
      child: Card(
        margin: EdgeInsets.zero,
        child: Padding(
          padding: const EdgeInsets.all(12),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Icon(kind.icon, size: 18),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      'Shared ${kind.label.toLowerCase()}',
                      style: theme.textTheme.labelMedium,
                    ),
                  ),
                  if (widget.onEdit != null && view is! SharedPollView)
                    IconButton(
                      tooltip: 'Rename',
                      onPressed: _editable ? _rename : null,
                      icon: const Icon(Icons.drive_file_rename_outline),
                    ),
                ],
              ),
              Text(
                view.title,
                style: theme.textTheme.titleMedium,
                textDirection: contentDirection(view.title),
              ),
              const SizedBox(height: 8),
              body,
              if (_busy) const LinearProgressIndicator(),
              if (_error case final error?) _errorText(context, error),
            ],
          ),
        ),
      ),
    );
  }

  Widget _note(SharedNoteView note) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      if (note.text.isEmpty)
        const Text('No note text yet.')
      else
        Text(
          note.text,
          textDirection: contentDirection(note.text),
          maxLines: 5,
          overflow: TextOverflow.ellipsis,
        ),
      Wrap(
        children: [
          if (note.text.isNotEmpty)
            TextButton(
              onPressed: () => _showDetails(
                context,
                note.title,
                SelectableText(
                  note.text,
                  textDirection: contentDirection(note.text),
                ),
              ),
              child: const Text('Read note'),
            ),
          if (widget.onEdit != null)
            TextButton(
              onPressed: _editable ? () => _editNote(note) : null,
              child: const Text('Edit note'),
            ),
        ],
      ),
    ],
  );

  Widget _checklist(SharedChecklistView checklist) {
    final items = checklist.items;
    final tally = items.where((item) => item.checked).length;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('$tally of ${items.length} complete'),
        for (final item in _expanded ? items : items.take(4))
          _ChecklistRow(
            key: ValueKey(item.id),
            item: item,
            members: widget.members,
            viewerId: widget.viewerId,
            onCheck: _editable
                ? (value) =>
                      _apply(SharedChecklistUpdate(id: item.id, checked: value))
                : null,
            onEdit: _editable ? () => _editItem(item) : null,
            onRemove: _editable ? () => _removeItem(item) : null,
          ),
        Wrap(
          children: [
            if (items.length > 4)
              TextButton(
                onPressed: () => setState(() => _expanded = !_expanded),
                child: Text(_expanded ? 'Show fewer items' : 'Show all items'),
              ),
            if (widget.onEdit != null)
              TextButton.icon(
                onPressed: _editable && items.length < _maxItems
                    ? () => _editItem()
                    : null,
                icon: const Icon(Icons.add),
                label: const Text('Add item'),
              ),
          ],
        ),
      ],
    );
  }

  Widget _reminder(SharedReminderView reminder) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text('Due ${_formatDue(context, reminder.dueAtMs)}'),
      Text(reminder.completed ? 'Completed' : 'Open reminder'),
      if (reminder.details.isNotEmpty)
        Text(
          reminder.details,
          textDirection: contentDirection(reminder.details),
          maxLines: 5,
          overflow: TextOverflow.ellipsis,
        ),
      Wrap(
        children: [
          if (reminder.details.isNotEmpty)
            TextButton(
              onPressed: () => _showDetails(
                context,
                reminder.title,
                SelectableText(
                  reminder.details,
                  textDirection: contentDirection(reminder.details),
                ),
              ),
              child: const Text('Read details'),
            ),
          if (widget.onEdit != null) ...[
            TextButton(
              onPressed: _editable ? () => _editReminder(reminder) : null,
              child: const Text('Edit reminder'),
            ),
            TextButton(
              onPressed: _editable
                  ? () => _apply(
                      SharedReminderUpdate(completed: !reminder.completed),
                    )
                  : null,
              child: Text(
                reminder.completed ? 'Reopen reminder' : 'Mark complete',
              ),
            ),
          ],
        ],
      ),
    ],
  );
}

class _ChecklistRow extends StatelessWidget {
  const _ChecklistRow({
    super.key,
    required this.item,
    required this.members,
    this.viewerId,
    this.onCheck,
    this.onEdit,
    this.onRemove,
  });

  final SharedChecklistItem item;
  final List<SharedObjectMember> members;
  final String? viewerId;
  final ValueChanged<bool>? onCheck;
  final VoidCallback? onEdit;
  final VoidCallback? onRemove;

  @override
  Widget build(BuildContext context) {
    final assignee = item.assigneeId;
    final due = item.dueAtMs;
    return Row(
      children: [
        Semantics(
          label: 'Complete ${item.text}',
          child: Checkbox(
            value: item.checked,
            onChanged: onCheck == null ? null : (value) => onCheck!(value!),
          ),
        ),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(item.text, textDirection: contentDirection(item.text)),
              if (assignee != null)
                Text('Assigned to ${_memberName(assignee, members, viewerId)}'),
              if (due != null) Text('Due ${_formatDue(context, due)}'),
            ],
          ),
        ),
        if (onEdit != null || onRemove != null)
          PopupMenuButton<bool>(
            tooltip: 'Item actions',
            onSelected: (edit) => (edit ? onEdit : onRemove)?.call(),
            itemBuilder: (_) => [
              if (onEdit != null)
                const PopupMenuItem(value: true, child: Text('Edit item')),
              if (onRemove != null)
                const PopupMenuItem(value: false, child: Text('Remove item')),
            ],
          ),
      ],
    );
  }
}

class _PollContent extends StatefulWidget {
  const _PollContent({
    super.key,
    required this.poll,
    required this.members,
    this.viewerId,
    this.onVote,
    this.onClose,
  });

  final SharedPollView poll;
  final List<SharedObjectMember> members;
  final String? viewerId;
  final Future<bool> Function(List<int>)? onVote;
  final VoidCallback? onClose;

  @override
  State<_PollContent> createState() => _PollContentState();
}

class _PollContentState extends State<_PollContent> {
  Set<int>? _draft;
  Set<int>? _hiddenSaved;
  String? _feedback;

  List<SharedPollBallot>? get _results =>
      widget.poll.hideResultsUntilClose && !widget.poll.closed
      ? null
      : widget.poll.ballots;

  Set<int> get _saved {
    final results = _results;
    if (results == null) return _hiddenSaved ?? const {};
    for (final ballot in results) {
      if (ballot.author == widget.viewerId) return ballot.choices.toSet();
    }
    return const {};
  }

  void _choose(int index, bool selected) {
    setState(() {
      _feedback = null;
      if (widget.poll.multiple) {
        final draft = _draft ??= {..._saved};
        selected ? draft.add(index) : draft.remove(index);
      } else {
        _draft = {index};
      }
    });
  }

  Future<void> _vote(Set<int> choices) async {
    final vote = widget.onVote;
    if (vote == null) return;
    final sorted = choices.toList()..sort();
    if (!await vote(sorted) || !mounted) return;
    setState(() {
      _draft = null;
      _feedback = sorted.isEmpty ? 'Vote withdrawn.' : 'Vote saved.';
      if (widget.poll.hideResultsUntilClose && !widget.poll.closed) {
        _hiddenSaved = sorted.toSet();
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final poll = widget.poll;
    final results = _results;
    final selection = _draft ?? _saved;
    final canVote = !poll.closed && widget.onVote != null;
    Widget option(int index) {
      final label = poll.options[index];
      final count = results
          ?.where((ballot) => ballot.choices.contains(index))
          .length;
      return Text(
        count == null
            ? label
            : '$label · $count ${count == 1 ? 'vote' : 'votes'}',
        textDirection: contentDirection(label),
      );
    }

    final options = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (var index = 0; index < poll.options.length; index++)
          if (poll.closed)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 6),
              child: option(index),
            )
          else if (poll.multiple)
            CheckboxListTile(
              contentPadding: EdgeInsets.zero,
              title: option(index),
              value: selection.contains(index),
              onChanged: canVote ? (checked) => _choose(index, checked!) : null,
              controlAffinity: ListTileControlAffinity.leading,
            )
          else
            RadioListTile<int>(
              contentPadding: EdgeInsets.zero,
              value: index,
              title: option(index),
              enabled: canVote,
            ),
      ],
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const Text('Votes are signed and not anonymous.'),
        if (poll.closed) const Text('Poll closed'),
        if (!poll.closed && poll.hideResultsUntilClose)
          const Text('Results will be shown after the poll closes.'),
        if (!poll.closed)
          Text(
            poll.multiple
                ? 'Choose one or more options.'
                : 'Choose one option.',
          ),
        if (!poll.closed && !poll.multiple)
          RadioGroup<int>(
            groupValue: selection.firstOrNull,
            onChanged: (index) {
              if (canVote && index != null) _choose(index, true);
            },
            child: options,
          )
        else
          options,
        if (_feedback case final feedback? when !poll.closed)
          Semantics(liveRegion: true, child: Text(feedback)),
        Wrap(
          children: [
            if (canVote) ...[
              FilledButton(
                onPressed: selection.isEmpty ? null : () => _vote(selection),
                child: const Text('Vote'),
              ),
              if (_saved.isNotEmpty || poll.hideResultsUntilClose)
                TextButton(
                  onPressed: () => _vote(const {}),
                  child: const Text('Withdraw vote'),
                ),
            ],
            if (results != null &&
                results.any((ballot) => ballot.choices.isNotEmpty))
              TextButton(
                onPressed: () => _showDetails(
                  context,
                  'Signed voters',
                  Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      for (final ballot in results.where(
                        (ballot) => ballot.choices.isNotEmpty,
                      ))
                        ListTile(
                          contentPadding: EdgeInsets.zero,
                          title: Text(
                            _memberName(
                              ballot.author,
                              widget.members,
                              widget.viewerId,
                            ),
                          ),
                          subtitle: Text(
                            ballot.choices
                                .where((i) => i >= 0 && i < poll.options.length)
                                .map((i) => poll.options[i])
                                .join(', '),
                          ),
                        ),
                    ],
                  ),
                ),
                child: const Text('Show voters'),
              ),
            if (!poll.closed && widget.onClose != null)
              TextButton(
                onPressed: widget.onClose,
                child: const Text('Close poll'),
              ),
          ],
        ),
      ],
    );
  }
}

class _OptionDraft {
  String value = '';
}

class _CreateDialog extends StatefulWidget {
  const _CreateDialog({
    required this.kind,
    required this.members,
    required this.onCreate,
  });

  final _Kind kind;
  final List<SharedObjectMember> members;
  final SharedObjectCreateCallback onCreate;

  @override
  State<_CreateDialog> createState() => _CreateDialogState();
}

class _CreateDialogState extends State<_CreateDialog> {
  String _title = '';
  String _text = '';
  int? _due;
  bool _multiple = false;
  bool _hidden = false;
  final _options = [_OptionDraft(), _OptionDraft()];
  final _items = <SharedChecklistItem>[];

  SharedObjectInit _read() => switch (widget.kind) {
    _Kind.note => SharedNoteInit(title: _title, text: _text),
    _Kind.checklist => SharedChecklistInit(title: _title, items: _items),
    _Kind.reminder => SharedReminderInit(
      title: _title,
      details: _text,
      dueAtMs: _due!,
    ),
    _Kind.poll => _pollInit(),
  };

  SharedPollInit _pollInit() {
    final options = _options.map((option) => option.value).toList();
    if (options.toSet().length != options.length) {
      throw const _FormIssue('Use distinct poll options.');
    }
    return SharedPollInit(
      question: _title,
      options: options,
      multiple: _multiple,
      hideResultsUntilClose: _hidden,
    );
  }

  Future<void> _item([SharedChecklistItem? item]) async {
    await _showItemForm(context, widget.members, item, (next) async {
      if (!mounted) return;
      setState(() {
        if (item == null) {
          _items.add(next);
        } else {
          _items[_items.indexOf(item)] = next;
        }
      });
    });
  }

  @override
  Widget build(BuildContext context) {
    final kind = widget.kind;
    return _SubmitDialog<SharedObjectInit>(
      title: 'Create ${kind.label.toLowerCase()}',
      action: 'Share',
      read: _read,
      submit: widget.onCreate,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _input(
            kind == _Kind.poll ? 'Question' : 'Title',
            _title,
            (value) => _title = value,
            maxBytes: _titleBytes,
          ),
          if (kind == _Kind.note)
            _input(
              'Note text',
              _text,
              (value) => _text = value,
              maxBytes: _noteBytes,
              label: false,
              lines: 5,
            ),
          if (kind == _Kind.checklist) ...[
            for (final item in _items)
              _ChecklistRow(
                key: ValueKey(item.id),
                item: item,
                members: widget.members,
                onEdit: () => _item(item),
                onRemove: () => setState(() => _items.remove(item)),
              ),
            TextButton.icon(
              onPressed: _items.length < _maxItems ? () => _item() : null,
              icon: const Icon(Icons.add),
              label: const Text('Add item'),
            ),
          ],
          if (kind == _Kind.reminder) ...[
            _input(
              'Details',
              _text,
              (value) => _text = value,
              maxBytes: _detailsBytes,
              label: false,
              lines: 3,
            ),
            _DueField(
              initialValue: _due,
              requiredDate: true,
              onChanged: (value) => _due = value,
            ),
          ],
          if (kind == _Kind.poll) ...[
            for (var i = 0; i < _options.length; i++)
              Row(
                key: ObjectKey(_options[i]),
                children: [
                  Expanded(child: _optionField(_options[i], i + 1)),
                  if (_options.length > 2)
                    IconButton(
                      tooltip: 'Remove option ${i + 1}',
                      onPressed: _removeOption(_options[i]),
                      icon: const Icon(Icons.remove_circle_outline),
                    ),
                ],
              ),
            TextButton.icon(
              onPressed: _options.length < _maxOptions
                  ? () => setState(() => _options.add(_OptionDraft()))
                  : null,
              icon: const Icon(Icons.add),
              label: const Text('Add option'),
            ),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Allow multiple choices'),
              value: _multiple,
              onChanged: (value) => setState(() => _multiple = value),
            ),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Hide results until close'),
              value: _hidden,
              onChanged: (value) => setState(() => _hidden = value),
            ),
            const Text('Votes are signed and not anonymous.'),
          ],
        ],
      ),
    );
  }

  Widget _optionField(_OptionDraft option, int number) => _input(
    'Option $number',
    option.value,
    (value) => option.value = value,
    maxBytes: _titleBytes,
  );

  VoidCallback _removeOption(_OptionDraft option) =>
      () => setState(() => _options.remove(option));
}

Future<void> _showItemForm(
  BuildContext context,
  List<SharedObjectMember> members,
  SharedChecklistItem? item,
  Future<void> Function(SharedChecklistItem) submit,
) {
  final id = item?.id ?? _newItemId();
  var draftText = item?.text ?? '';
  var draftAssignee = item?.assigneeId;
  var draftDue = item?.dueAtMs;
  final memberNames = {
    for (final member in members) member.id: member.displayName,
  };
  if (draftAssignee case final id?) memberNames.putIfAbsent(id, () => id);
  return _showForm<SharedChecklistItem>(
    context,
    title: item == null ? 'Add item' : 'Edit item',
    child: Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _input(
          'Item text',
          draftText,
          (value) => draftText = value,
          maxBytes: _itemBytes,
        ),
        DropdownButtonFormField<String>(
          initialValue: draftAssignee ?? '',
          isExpanded: true,
          decoration: const InputDecoration(labelText: 'Assignee'),
          items: [
            const DropdownMenuItem(value: '', child: Text('Unassigned')),
            for (final entry in memberNames.entries)
              DropdownMenuItem(
                value: entry.key,
                child: Text(entry.value, overflow: TextOverflow.ellipsis),
              ),
          ],
          onChanged: (value) => draftAssignee = value == '' ? null : value,
        ),
        _DueField(
          initialValue: draftDue,
          onChanged: (value) => draftDue = value,
        ),
      ],
    ),
    read: () => SharedChecklistItem(
      id: id,
      text: draftText,
      checked: item?.checked ?? false,
      assigneeId: draftAssignee,
      dueAtMs: draftDue,
    ),
    submit: submit,
  );
}

class _DueField extends StatelessWidget {
  const _DueField({
    this.initialValue,
    this.requiredDate = false,
    required this.onChanged,
  });

  final int? initialValue;
  final bool requiredDate;
  final ValueChanged<int?> onChanged;

  Future<int?> _pick(BuildContext context, int? value) async {
    final current = value == null
        ? DateTime.now()
        : DateTime.fromMillisecondsSinceEpoch(value);
    final firstDate = DateTime(1969, 12, 31);
    final lastDate = DateTime(9999, 12, 31);
    final day = DateUtils.dateOnly(current);
    final date = await showDatePicker(
      context: context,
      firstDate: firstDate,
      lastDate: lastDate,
      initialDate: day.isBefore(firstDate)
          ? firstDate
          : day.isAfter(lastDate)
          ? lastDate
          : day,
    );
    if (date == null || !context.mounted) return null;
    final time = await showTimePicker(
      context: context,
      initialTime: TimeOfDay.fromDateTime(current),
    );
    if (time == null) return null;
    return DateTime(
      date.year,
      date.month,
      date.day,
      time.hour,
      time.minute,
    ).millisecondsSinceEpoch;
  }

  @override
  Widget build(BuildContext context) => FormField<int>(
    initialValue: initialValue,
    validator: (value) => value == null
        ? (requiredDate ? 'Choose a due date and time.' : null)
        : value < 1 || value > _maxDueAtMs
        ? 'Due date is out of range.'
        : null,
    builder: (field) => InputDecorator(
      decoration: InputDecoration(
        labelText: 'Due date and time',
        errorText: field.errorText,
      ),
      child: Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          TextButton(
            onPressed: () async {
              final due = await _pick(context, field.value);
              if (due == null || !field.mounted) return;
              field.didChange(due);
              onChanged(due);
            },
            child: Text(
              field.value == null
                  ? 'Set due date'
                  : _formatDue(context, field.value!),
            ),
          ),
          if (!requiredDate && field.value != null)
            IconButton(
              tooltip: 'Clear due date',
              onPressed: () {
                field.didChange(null);
                onChanged(null);
              },
              icon: const Icon(Icons.clear),
            ),
        ],
      ),
    ),
  );
}

class _FormIssue implements Exception {
  const _FormIssue(this.message);
  final String message;
}

Future<void> _showForm<T>(
  BuildContext context, {
  required String title,
  required Widget child,
  required T? Function() read,
  required Future<void> Function(T value) submit,
}) => showDialog<void>(
  context: context,
  barrierDismissible: false,
  builder: (_) =>
      _SubmitDialog<T>(title: title, read: read, submit: submit, child: child),
);

class _SubmitDialog<T> extends StatefulWidget {
  const _SubmitDialog({
    required this.title,
    this.action = 'Save',
    required this.read,
    required this.submit,
    required this.child,
  });

  final String title;
  final String action;
  final T? Function() read;
  final Future<void> Function(T value) submit;
  final Widget child;

  @override
  State<_SubmitDialog<T>> createState() => _SubmitDialogState<T>();
}

class _SubmitDialogState<T> extends State<_SubmitDialog<T>> {
  final _form = GlobalKey<FormState>();
  bool _busy = false;
  String? _error;

  Future<void> _save() async {
    if (_busy || !_form.currentState!.validate()) return;
    FocusScope.of(context).unfocus();
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final value = widget.read();
      if (value != null) await widget.submit(value);
      if (mounted) Navigator.of(context).pop();
    } on _FormIssue catch (issue) {
      if (mounted) setState(() => _error = issue.message);
    } catch (_) {
      if (mounted) setState(() => _error = 'Could not save. Please try again.');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => PopScope(
    canPop: !_busy,
    child: AlertDialog(
      scrollable: true,
      title: Text(widget.title),
      content: SizedBox(
        width: 420,
        child: Form(
          key: _form,
          child: AbsorbPointer(
            absorbing: _busy,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                widget.child,
                if (_busy) const LinearProgressIndicator(),
                if (_error case final error?) _errorText(context, error),
              ],
            ),
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: _busy ? null : () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          onPressed: _busy ? null : _save,
          child: Text(widget.action),
        ),
      ],
    ),
  );
}

Widget _input(
  String name,
  String initial,
  ValueChanged<String> onChanged, {
  required int maxBytes,
  bool label = true,
  int lines = 1,
}) => Padding(
  padding: const EdgeInsets.only(bottom: 8),
  child: TextFormField(
    initialValue: initial,
    minLines: lines == 1 ? 1 : min(lines, 3),
    maxLines: lines,
    decoration: InputDecoration(labelText: name),
    onChanged: (value) => onChanged(label ? value.trim() : value),
    validator: (value) {
      final text = label ? (value ?? '').trim() : value ?? '';
      if (label && text.isEmpty) return 'Required';
      if (text.contains('\u0000')) return 'Text contains an invalid character.';
      if (utf8.encode(text).length > maxBytes) {
        return 'Text is too long (limit: $maxBytes bytes).';
      }
      return null;
    },
  ),
);

Future<bool> _confirm(
  BuildContext context,
  String title,
  String explanation,
  String confirm,
) async =>
    await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(title),
        content: Text(explanation),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            onPressed: () => Navigator.of(context).pop(true),
            child: Text(confirm),
          ),
        ],
      ),
    ) ??
    false;

Future<void> _showDetails(BuildContext context, String title, Widget child) =>
    showDialog<void>(
      context: context,
      builder: (context) => AlertDialog(
        scrollable: true,
        title: Text(title, textDirection: contentDirection(title)),
        content: SizedBox(width: 420, child: child),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(),
            child: const Text('Done'),
          ),
        ],
      ),
    );

Widget _errorText(BuildContext context, String text) => Semantics(
  liveRegion: true,
  child: Text(
    text,
    style: TextStyle(color: Theme.of(context).colorScheme.error),
  ),
);

String _formatDue(BuildContext context, int dueAtMs) {
  final date = DateTime.fromMillisecondsSinceEpoch(dueAtMs);
  final l10n = MaterialLocalizations.of(context);
  final time = l10n.formatTimeOfDay(
    TimeOfDay.fromDateTime(date),
    alwaysUse24HourFormat: MediaQuery.alwaysUse24HourFormatOf(context),
  );
  return '${l10n.formatMediumDate(date)} ${l10n.formatYear(date)} · $time';
}

String _memberName(
  String id,
  List<SharedObjectMember> members, [
  String? viewerId,
]) {
  if (id == viewerId) return 'You';
  for (final member in members) {
    if (member.id == id && member.displayName.isNotEmpty) {
      return member.displayName;
    }
  }
  return id;
}

String _newItemId() {
  // UUIDv7, so the core's key order usually follows item creation time.
  final random = Random.secure();
  final bytes = List.generate(16, (_) => random.nextInt(256));
  var epochMs = DateTime.now().millisecondsSinceEpoch;
  for (var i = 5; i >= 0; i--) {
    bytes[i] = epochMs % 256;
    epochMs ~/= 256;
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x70;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  return bytes.map((byte) => byte.toRadixString(16).padLeft(2, '0')).join();
}

SharedNoteSplice _noteSplice(String before, String after) {
  final old = before.runes.toList();
  final next = after.runes.toList();
  var start = 0;
  while (start < old.length &&
      start < next.length &&
      old[start] == next[start]) {
    start++;
  }
  var oldEnd = old.length;
  var nextEnd = next.length;
  while (oldEnd > start &&
      nextEnd > start &&
      old[oldEnd - 1] == next[nextEnd - 1]) {
    oldEnd--;
    nextEnd--;
  }
  return SharedNoteSplice(
    start: start,
    delete: oldEnd - start,
    insert: String.fromCharCodes(next.getRange(start, nextEnd)),
  );
}

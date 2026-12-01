import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/routing.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import '../../l10n/l10n.dart';

class CreateGroupScreen extends StatefulWidget {
  const CreateGroupScreen({super.key});

  @override
  State<CreateGroupScreen> createState() => _CreateGroupScreenState();
}

class _CreateGroupScreenState extends State<CreateGroupScreen> {
  final _name = TextEditingController();
  final Set<AccountId> _picked = {};
  bool _busy = false;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  Future<void> _create() async {
    final app = context.read<AppController>();
    setState(() => _busy = true);
    final id = await guard(context, () => app.core.createGroup(_name.text.trim(), _picked.toList()));
    if (!mounted) return;
    setState(() => _busy = false);
    if (id == null) return;
    await app.refreshConversations();
    if (!mounted) return;
    Navigator.of(context).pop();
    await AppNav.openChat(context, id);
  }

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final contacts = app.accepted..sort((a, b) => a.displayName.compareTo(b.displayName));
    final ok = _name.text.trim().isNotEmpty && _picked.isNotEmpty && !_busy;
    return Scaffold(
      appBar: AppBar(
        title: Text(context.l10n.newGroup),
        actions: [
          TextButton(onPressed: ok ? _create : null, child: Text(context.l10n.create)),
        ],
      ),
      body: Constrained(
        child: ListView(
          children: [
            Padding(
              padding: const EdgeInsets.all(16),
              child: TextField(
                key: const ValueKey('group-name'),
                controller: _name,
                autofocus: true,
                decoration: InputDecoration(
                  labelText: context.l10n.groupName,
                  helperText: context.l10n.groupNameHelper,
                ),
                onChanged: (_) => setState(() {}),
              ),
            ),
            SectionHeader(context.l10n.membersSelected(_picked.length)),
            for (final c in contacts)
              CheckboxListTile(
                value: _picked.contains(c.accountId),
                onChanged: (v) => setState(() =>
                    v == true ? _picked.add(c.accountId) : _picked.remove(c.accountId)),
                secondary: Avatar(name: c.displayName, image: c.profile?.avatar),
                title: Text(c.displayName),
                subtitle: Text(c.email),
              ),
            if (contacts.isEmpty)
              Padding(
                padding: const EdgeInsets.all(16),
                child: Text(context.l10n.addContactsFirst),
              ),
          ],
        ),
      ),
    );
  }
}

/// Picks contacts not already in [exclude].
Future<List<AccountId>?> pickContacts(BuildContext context,
    {required String title, Set<AccountId> exclude = const {}}) {
  final app = context.read<AppController>();
  final options = app.accepted.where((c) => !exclude.contains(c.accountId)).toList();
  final picked = <AccountId>{};
  return showDialog<List<AccountId>>(
    context: context,
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, setState) => AlertDialog(
        title: Text(title),
        content: SizedBox(
          width: 360,
          height: 360,
          child: options.isEmpty
              ? Center(child: Text(context.l10n.everyoneAlreadyHere))
              : ListView(children: [
                  for (final c in options)
                    CheckboxListTile(
                      value: picked.contains(c.accountId),
                      onChanged: (v) => setState(() =>
                          v == true ? picked.add(c.accountId) : picked.remove(c.accountId)),
                      title: Text(c.displayName),
                    ),
                ]),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: Text(context.l10n.cancel)),
          FilledButton(
            onPressed: picked.isEmpty ? null : () => Navigator.pop(ctx, picked.toList()),
            child: Text(context.l10n.add),
          ),
        ],
      ),
    ),
  );
}

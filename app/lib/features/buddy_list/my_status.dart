// "Me" header on the buddy list: status menu (Active/Idle automatic, Busy),
// personal and away messages, display name and avatar.
import 'package:file_selector/file_selector.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';

PresenceView myPresenceView(AppController app) => PresenceView(
      overall: app.connection.kind == ConnectionKind.offline
          ? OverallPresence.offline
          : app.presence == PresenceState.idle
              ? OverallPresence.idle
              : OverallPresence.active,
      device: app.account?.deviceKind,
      busy: app.busy,
    );

String myStatusLabel(AppController app) {
  if (app.connection.kind == ConnectionKind.offline) return 'Offline';
  if (app.busy) return 'Busy';
  return app.presence == PresenceState.idle ? 'Idle (automatic)' : 'Active';
}

class MyStatusHeader extends StatelessWidget {
  const MyStatusHeader({super.key});

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final t = Theme.of(context);
    final pm = app.profile.personalMessage;
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 10, 8, 6),
      child: Row(
        children: [
          InkWell(
            customBorder: const CircleBorder(),
            onTap: () => showEditProfile(context),
            child: Avatar(
              name: app.profile.displayName,
              image: app.profile.avatar,
              size: 48,
              presence: myPresenceView(app),
            ),
          ),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(children: [
                  Flexible(
                    child: Text(app.profile.displayName,
                        overflow: TextOverflow.ellipsis,
                        style: t.textTheme.titleMedium?.copyWith(fontWeight: FontWeight.w600)),
                  ),
                  const StatusMenuButton(),
                ]),
                InkWell(
                  onTap: () => editPersonalMessage(context),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 2),
                    child: Text(
                      pm.isEmpty ? 'Share a personal message…' : pm,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: t.textTheme.bodySmall?.copyWith(
                        fontStyle: pm.isEmpty ? FontStyle.italic : null,
                        color: t.colorScheme.onSurfaceVariant,
                      ),
                    ),
                  ),
                ),
                if (app.busy && app.profile.awayMessage.isNotEmpty)
                  Text('Away: ${app.profile.awayMessage}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: t.textTheme.bodySmall?.copyWith(fontStyle: FontStyle.italic)),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class StatusMenuButton extends StatelessWidget {
  const StatusMenuButton({super.key});

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    return PopupMenuButton<String>(
      key: const ValueKey('status-menu'),
      tooltip: 'Change status',
      onSelected: (v) async {
        switch (v) {
          case 'active':
            await guard(context, () => app.setBusy(false));
          case 'busy':
            await guard(context, () => app.setBusy(true));
          case 'away':
            await editAwayMessage(context);
          case 'pm':
            await editPersonalMessage(context);
          case 'profile':
            await showEditProfile(context);
        }
      },
      itemBuilder: (_) => [
        CheckedPopupMenuItem(
          value: 'active',
          checked: !app.busy,
          child: Text(app.presence == PresenceState.idle && !app.busy
              ? 'Active (idle: automatic)'
              : 'Active'),
        ),
        CheckedPopupMenuItem(value: 'busy', checked: app.busy, child: const Text('Busy')),
        const PopupMenuDivider(),
        const PopupMenuItem(value: 'away', child: Text('Away message…')),
        const PopupMenuItem(value: 'pm', child: Text('Personal message…')),
        const PopupMenuItem(value: 'profile', child: Text('Name and picture…')),
      ],
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          Text('(${myStatusLabel(app)})', style: Theme.of(context).textTheme.bodySmall),
          const Icon(Icons.arrow_drop_down, size: 18),
        ]),
      ),
    );
  }
}

Future<void> editPersonalMessage(BuildContext context) async {
  final app = context.read<AppController>();
  final v = await promptText(context,
      title: 'Personal message',
      initial: app.profile.personalMessage,
      hint: "What's on your mind?",
      maxLength: 140,
      allowEmpty: true);
  if (v != null && context.mounted) {
    await guard(context, () => app.saveProfile(personalMessage: v.trim()));
  }
}

Future<void> editAwayMessage(BuildContext context) async {
  final app = context.read<AppController>();
  final v = await promptText(context,
      title: 'Away message',
      initial: app.profile.awayMessage,
      hint: 'Shown while you are busy, idle or offline',
      maxLength: 140,
      allowEmpty: true);
  if (v != null && context.mounted) {
    await guard(context, () => app.saveProfile(awayMessage: v.trim()));
  }
}

Future<void> showEditProfile(BuildContext context) =>
    showDialog<void>(context: context, builder: (_) => const _EditProfileDialog());

class _EditProfileDialog extends StatefulWidget {
  const _EditProfileDialog();

  @override
  State<_EditProfileDialog> createState() => _EditProfileDialogState();
}

class _EditProfileDialogState extends State<_EditProfileDialog> {
  late final AppController app = context.read<AppController>();
  late final _name = TextEditingController(text: app.profile.displayName);
  late final _pm = TextEditingController(text: app.profile.personalMessage);
  late final _away = TextEditingController(text: app.profile.awayMessage);
  late var _avatar = app.profile.avatar;
  bool _clearAvatar = false;

  @override
  void dispose() {
    _name.dispose();
    _pm.dispose();
    _away.dispose();
    super.dispose();
  }

  Future<void> _pick() async {
    const types = XTypeGroup(label: 'Images', extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp']);
    final f = await openFile(acceptedTypeGroups: [types]);
    if (f == null) return;
    final bytes = await f.readAsBytes();
    if (bytes.length > 2 * 1024 * 1024) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(const SnackBar(content: Text('Pick an image under 2 MB')));
      }
      return;
    }
    setState(() {
      _avatar = bytes;
      _clearAvatar = false;
    });
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Your profile'),
      content: SizedBox(
        width: 380,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Avatar(name: _name.text, image: _clearAvatar ? null : _avatar, size: 72),
              Row(mainAxisAlignment: MainAxisAlignment.center, children: [
                TextButton(onPressed: _pick, child: const Text('Change picture')),
                if (_avatar != null && !_clearAvatar)
                  TextButton(
                    onPressed: () => setState(() => _clearAvatar = true),
                    child: const Text('Remove'),
                  ),
              ]),
              TextField(
                controller: _name,
                decoration: const InputDecoration(labelText: 'Display name'),
                onChanged: (_) => setState(() {}),
              ),
              TextField(
                controller: _pm,
                maxLength: 140,
                decoration: const InputDecoration(labelText: 'Personal message'),
              ),
              TextField(
                controller: _away,
                maxLength: 140,
                decoration: const InputDecoration(
                  labelText: 'Away message',
                  helperText: 'Shown while you are busy, idle or offline',
                ),
              ),
              const SizedBox(height: 8),
              Text(
                'Your profile is end-to-end encrypted: only your contacts can see it.',
                style: Theme.of(context).textTheme.bodySmall,
              ),
            ],
          ),
        ),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        FilledButton(
          onPressed: () async {
            final ok = await guard(context, () async {
              await app.saveProfile(
                displayName: _name.text.trim(),
                personalMessage: _pm.text.trim(),
                awayMessage: _away.text.trim(),
                avatar: _avatar,
                clearAvatar: _clearAvatar,
              );
              return true;
            });
            if (ok == true && context.mounted) Navigator.pop(context);
          },
          child: const Text('Save'),
        ),
      ],
    );
  }
}

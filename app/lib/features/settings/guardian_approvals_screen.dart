import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';

class GuardianApprovalsScreen extends StatefulWidget {
  const GuardianApprovalsScreen({super.key});

  @override
  State<GuardianApprovalsScreen> createState() => _GuardianApprovalsScreenState();
}

class _GuardianApprovalsScreenState extends State<GuardianApprovalsScreen> {
  late Future<(List<GuardianApproval>, Uuid?)> _page;
  bool _deciding = false;

  @override
  void initState() {
    super.initState();
    _page = context.read<AppController>().core.guardianApprovals();
  }

  void _load([Uuid? after]) {
    setState(() => _page = context.read<AppController>().core.guardianApprovals(afterId: after));
  }

  Future<void> _decide(GuardianApproval approval, bool approve) async {
    setState(() => _deciding = true);
    final core = context.read<AppController>().core;
    try {
      await guard(context, () => core.decideGuardianApproval(approval.id, approve: approve));
      if (mounted) _load();
    } finally {
      if (mounted) setState(() => _deciding = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    return Scaffold(
      appBar: AppBar(title: const Text('Guardian approvals'), actions: [
        IconButton(icon: const Icon(Icons.refresh), tooltip: 'Refresh', onPressed: () => _load()),
      ]),
      body: FutureBuilder<(List<GuardianApproval>, Uuid?)>(
        future: _page,
        builder: (ctx, snapshot) {
          if (snapshot.connectionState != ConnectionState.done) {
            return const Center(child: CircularProgressIndicator());
          }
          if (snapshot.hasError) {
            final e = snapshot.error;
            return Center(child: Text(e is CoreError ? e.message : 'Could not load approvals.'));
          }
          final (approvals, next) = snapshot.requireData;
          if (approvals.isEmpty) return const Center(child: Text('No approval requests.'));
          return ListView(children: [
            for (final a in approvals)
              ListTile(
                title: Text(a.kind == 'contact' ? 'Contact approval' : 'Group admission'),
                subtitle: Text([
                  'Supervised account: ${app.nameOf(a.supervisedAccountId)} (${a.supervisedAccountId})',
                  'Requested by: ${app.nameOf(a.requesterAccountId)} (${a.requesterAccountId})',
                  if (a.contactAccountId case final id?) 'Contact: ${app.nameOf(id)} ($id)',
                  if (a.groupId case final id?) 'Group ID: $id',
                  for (final id in a.groupAccountIds) 'Member: ${app.nameOf(id)} ($id)',
                  for (final id in a.addedAccountIds) 'Joining: ${app.nameOf(id)} ($id)',
                  'Status: ${a.state}',
                ].join('\n')),
                trailing: a.state == 'pending' && a.expiresAt > DateTime.now().millisecondsSinceEpoch
                    ? Row(mainAxisSize: MainAxisSize.min, children: [
                        IconButton(icon: const Icon(Icons.check), tooltip: 'Approve', onPressed: _deciding ? null : () => _decide(a, true)),
                        IconButton(icon: const Icon(Icons.close), tooltip: 'Deny', onPressed: _deciding ? null : () => _decide(a, false)),
                      ])
                    : null,
              ),
            if (next != null) TextButton(onPressed: () => _load(next), child: const Text('More')),
          ]);
        },
      ),
    );
  }
}

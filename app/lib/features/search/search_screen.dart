// Global search: buddies, conversations and messages (local FTS in the
// core), plus opening msv://m/ permalinks.
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../app/routing.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';

class SearchScreen extends StatefulWidget {
  const SearchScreen({super.key});

  @override
  State<SearchScreen> createState() => _SearchScreenState();
}

class _SearchScreenState extends State<SearchScreen> {
  final _q = TextEditingController();
  List<SearchHit> _hits = [];
  int _seq = 0;

  @override
  void dispose() {
    _q.dispose();
    super.dispose();
  }

  Future<void> _search(String q) async {
    final seq = ++_seq;
    if (q.trim().isEmpty) {
      setState(() => _hits = []);
      return;
    }
    final hits = await context.read<AppController>().core.search(q, limit: 100);
    if (mounted && seq == _seq) setState(() => _hits = hits);
  }

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final q = _q.text.trim();
    final ql = q.toLowerCase();
    final isLink = q.startsWith('msv://m/');
    final buddies = q.isEmpty || isLink
        ? <ContactView>[]
        : app.accepted
            .where((c) =>
                c.displayName.toLowerCase().contains(ql) || c.email.toLowerCase().contains(ql))
            .toList();
    final groups = q.isEmpty || isLink
        ? <ConversationView>[]
        : app.conversations
            .where((c) => c.kind == ConversationKind.group && c.title.toLowerCase().contains(ql))
            .toList();

    return Scaffold(
      appBar: AppBar(
        title: TextField(
          key: const ValueKey('global-search'),
          controller: _q,
          autofocus: true,
          decoration: const InputDecoration(
            hintText: 'Search messages, buddies, or paste a message link',
            border: InputBorder.none,
          ),
          onChanged: (v) {
            setState(() {});
            _search(v);
          },
          onSubmitted: (v) {
            if (v.trim().startsWith('msv://m/')) AppNav.openPermalink(context, v.trim());
          },
        ),
        actions: [
          if (q.isNotEmpty)
            IconButton(
              tooltip: 'Clear',
              icon: const Icon(Icons.clear),
              onPressed: () {
                _q.clear();
                _search('');
              },
            ),
        ],
      ),
      body: Constrained(
        maxWidth: 720,
        child: ListView(
          children: [
            if (isLink)
              ListTile(
                leading: const Icon(Icons.link),
                title: const Text('Open message link'),
                subtitle: Text(q, maxLines: 1, overflow: TextOverflow.ellipsis),
                onTap: () => AppNav.openPermalink(context, q),
              ),
            if (buddies.isNotEmpty) ...[
              const SectionHeader('Buddies'),
              for (final c in buddies)
                ListTile(
                  leading: Avatar(name: c.displayName, image: c.profile?.avatar, presence: c.presence),
                  title: Text(c.displayName),
                  subtitle: Text(presenceLabel(c.presence)),
                  onTap: () => AppNav.openDm(context, c.accountId),
                ),
            ],
            if (groups.isNotEmpty) ...[
              const SectionHeader('Groups'),
              for (final g in groups)
                ListTile(
                  leading: Avatar(name: g.title, image: g.avatar, icon: Icons.group),
                  title: Text(g.title),
                  subtitle: Text('${g.members} members'),
                  onTap: () => AppNav.openChat(context, g.id),
                ),
            ],
            if (_hits.isNotEmpty) ...[
              SectionHeader('Messages (${_hits.length})'),
              for (final h in _hits)
                ListTile(
                  leading: const Icon(Icons.chat_bubble_outline),
                  title: _Highlighted(text: h.snippet, query: q),
                  subtitle: Text(
                    '${app.conversation(h.conv)?.title ?? 'Chat'} · ${app.nameOf(h.sender)} · '
                    '${formatListTime(h.sentAt)}',
                  ),
                  onTap: () => AppNav.openChat(context, h.conv, at: h.messageId),
                ),
            ],
            if (q.isNotEmpty && !isLink && _hits.isEmpty && buddies.isEmpty && groups.isEmpty)
              const Padding(
                padding: EdgeInsets.all(32),
                child: Center(child: Text('Nothing found on this device')),
              ),
            if (q.isEmpty)
              const Padding(
                padding: EdgeInsets.all(32),
                child: Center(
                  child: Text(
                    'Search runs on this device only. Your server never sees your messages.',
                    textAlign: TextAlign.center,
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

class _Highlighted extends StatelessWidget {
  const _Highlighted({required this.text, required this.query});

  final String text;
  final String query;

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    final i = query.isEmpty ? -1 : text.toLowerCase().indexOf(query.toLowerCase());
    if (i < 0) return Text(text, maxLines: 2, overflow: TextOverflow.ellipsis);
    return Text.rich(
      TextSpan(children: [
        TextSpan(text: text.substring(0, i)),
        TextSpan(
          text: text.substring(i, i + query.length),
          style: TextStyle(
            fontWeight: FontWeight.w700,
            backgroundColor: t.colorScheme.tertiaryContainer,
          ),
        ),
        TextSpan(text: text.substring(i + query.length)),
      ]),
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    );
  }
}

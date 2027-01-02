import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';

import 'beside.dart';
import 'desk.dart';
import 'form.dart';
import 'look.dart';
import 'mac.dart';
import 'rows.dart';
import 'words.dart';

/// All that waits for the user: what holds an agent back, what they have to decide, then the
/// replies not read yet.
class TodoList extends StatefulWidget {
  const TodoList({super.key, required this.desk, required this.onOpen, required this.padding});
  final Desk desk;
  final ValueChanged<String> onOpen;
  final EdgeInsets padding;
  @override
  State<TodoList> createState() => _TodoListState();
}

class _TodoListState extends State<TodoList> {
  final _busy = <String>{};
  final _unfolded = <String>{};

  Desk get _desk => widget.desk;

  Future<void> _do(String id, Future<void> Function() work) async {
    if (!_busy.add(id)) return;
    setState(() {});
    try {
      await work();
      HapticFeedback.mediumImpact();
    } on Refused catch (error) {
      // Answered elsewhere meanwhile.
      if (error.status == 404 || error.status == 409) {
        await _desk.refresh();
      } else if (mounted) {
        tell(context, error.message);
      }
    } on Unreachable {
      if (mounted) {
        tell(context, tr('Your Mac did not answer. Try again.', 'Votre Mac n’a pas répondu. Réessayez.'));
      }
    } finally {
      _busy.remove(id);
      if (mounted) setState(() {});
    }
  }

  /// One message for each conversation.
  Future<void> _send(List<Point> ready) async {
    for (final session in {for (final own in ready) own.session}) {
      await _desk.settleAll({
        for (final own in ready)
          if (own.session == session) own: _desk.prepared[own.id]!,
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final waiting = _desk.conversations.where((own) => own.waiting.isNotEmpty).toList();
    final unread = _desk.conversations
        .where((own) => own.unread && !own.running && own.waiting.isEmpty)
        .toList();
    final points = _desk.points.where((own) => !own.later).toList()
      ..sort((a, b) => a.created.compareTo(b.created));
    final aside = _desk.points.where((own) => own.later).toList();
    // Without anything newer, nothing is folded.
    final fold = points.any((own) => !old(own));
    final fresh = [...points.where((own) => !fold || !old(own))];
    final before = [...points.where((own) => fold && old(own))];
    final projects = <String, List<Point>>{};
    for (final own in fresh) {
      final project = _desk.project(_desk.conversation(own.session)?.project ?? '')?.name;
      projects.putIfAbsent(project ?? tr('To decide', 'À décider'), () => []).add(own);
    }
    final ready = [...points, ...aside].where((own) => _desk.prepared.containsKey(own.id)).toList();
    final none = waiting.isEmpty && unread.isEmpty && _desk.points.isEmpty;
    return ListView(
      padding: widget.padding,
      children: [
        Name(tr('To do', 'À traiter')),
        if (_desk.line == Line.lost) Away(_desk),
        if (!_desk.loaded && _desk.line != Line.lost)
          const Padding(padding: EdgeInsets.only(top: 110), child: CupertinoActivityIndicator()),
        if (_desk.loaded && none) Nothing(tr('Nothing waits for you.', 'Rien ne vous attend.')),
        for (final own in waiting) _asks(look, own),
        for (final MapEntry(key: name, value: own) in projects.entries) ...[
          Group(name),
          for (final point in own) _decide(point),
        ],
        if (before.isNotEmpty || aside.isNotEmpty) const SizedBox(height: 12),
        ..._folded(look, 'old', before, tr('older than a week', 'de plus d’une semaine')),
        ..._folded(look, 'aside', aside, tr('put aside', 'à revoir plus tard')),
        if (ready.isNotEmpty)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 14, 20, 0),
            child: Wide(
              ready.length == 1
                  ? tr('Send my answer', 'Envoyer ma réponse')
                  : tr('Send my ${ready.length} answers', 'Envoyer mes ${ready.length} réponses'),
              _busy.contains('answers') ? null : () => _do('answers', () => _send(ready)),
              dark: true,
            ),
          ),
        if (unread.isNotEmpty) Group(tr('To read', 'À lire')),
        for (final own in unread)
          ChatRow(
            _desk,
            own,
            widget.onOpen,
            project: _desk.project(own.project)?.name,
            key: ValueKey(own.id),
          ),
      ],
    );
  }

  Widget _card(Look look, String key, VoidCallback? onTap, List<Widget> children) => Padding(
    key: ValueKey(key),
    padding: const EdgeInsets.fromLTRB(20, 8, 20, 4),
    child: Press(
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.fromLTRB(16, 13, 16, 14),
        decoration: BoxDecoration(
          border: Border.all(color: look.line),
          borderRadius: BorderRadius.circular(22),
        ),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children),
      ),
    ),
  );

  Widget _asks(Look look, Conversation own) {
    final waits = own.waiting.first;
    final project = _desk.project(own.project)?.name;
    final (why, asked) = split(waits.text);
    final soft = TextStyle(fontSize: 15, height: 1.35, color: look.soft);
    final options = (waits.field?['options'] as List? ?? const <dynamic>[]).cast<Json>();
    final busy = _busy.contains(waits.id);
    return _card(look, own.id, () => widget.onOpen(own.id), [
      Row(
        children: [
          const Sign(waiting: true),
          const SizedBox(width: 9),
          Expanded(
            child: Text(
              named(own),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontWeight: FontWeight.w600),
            ),
          ),
          const SizedBox(width: 10),
          Text(ago(own.updated), style: soft),
        ],
      ),
      if (project != null) Text(project, style: soft),
      const SizedBox(height: 6),
      if (waits.permission)
        Text(
          waits.text.isEmpty ? about(own) : waits.text,
          maxLines: 3,
          overflow: TextOverflow.ellipsis,
          style: const TextStyle(fontFamily: 'Menlo', fontSize: 14, height: 1.4),
        )
      else ...[
        if (why != null) Text(why, maxLines: 5, overflow: TextOverflow.ellipsis, style: soft),
        Text(asked, style: const TextStyle(fontSize: 16, height: 1.35)),
      ],
      const SizedBox(height: 12),
      if (waits.permission)
        Row(
          children: [
            Expanded(
              child: Wide(
                tr('Refuse', 'Refuser'),
                busy
                    ? null
                    : () => _do(waits.id, () async {
                        await _desk.decide({'id': waits.id, 'sessionID': waits.session}, 'reject');
                        await _desk.refresh();
                      }),
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              // What is allowed is read whole first.
              child: Wide(tr('See and allow', 'Voir et autoriser'), () => widget.onOpen(own.id), dark: true),
            ),
          ],
        )
      else if (options.isNotEmpty)
        Wrap(
          spacing: 8,
          runSpacing: 8,
          children: [
            for (final option in options)
              Pill(
                option['label'] as String? ?? option['value'] as String,
                onTap: busy
                    ? null
                    : () => _do(waits.id, () async {
                        await _desk.answer(
                          {'id': waits.id, 'sessionID': waits.session},
                          {waits.field!['key'] as String: option['value']},
                        );
                        await _desk.refresh();
                      }),
              ),
            Pill(tr('Another answer', 'Autre réponse'), onTap: () => widget.onOpen(own.id)),
          ],
        )
      else
        Wide(tr('Answer', 'Répondre'), () => widget.onOpen(own.id), dark: true),
    ]);
  }

  Widget _decide(Point own) => Padding(
    key: ValueKey(own.id),
    padding: const EdgeInsets.symmetric(horizontal: 20),
    child: Asked(
      own,
      answer: _desk.prepared[own.id],
      when: ago(own.created),
      onTap: () async {
        await sheet<void>(
          context,
          (_) => Beside(
            desk: _desk,
            session: own.session,
            first: own.id,
            onOpen: () => widget.onOpen(own.session),
          ),
        );
        // What was answered there shows here.
        if (mounted) setState(() {});
      },
    ),
  );

  /// A line that says how many there are, and the decisions once it is open.
  List<Widget> _folded(Look look, String key, List<Point> points, String name) {
    if (points.isEmpty) return const [];
    final open = _unfolded.contains(key);
    return [
      Press(
        onTap: () => setState(() => open ? _unfolded.remove(key) : _unfolded.add(key)),
        child: Container(
          constraints: const BoxConstraints(minHeight: 46),
          padding: const EdgeInsets.symmetric(horizontal: 20),
          child: Row(
            children: [
              Expanded(
                child: Text('${points.length} $name', style: TextStyle(fontSize: 16, color: look.soft)),
              ),
              Icon(
                open ? CupertinoIcons.chevron_down : CupertinoIcons.chevron_forward,
                size: 15,
                color: look.soft,
              ),
            ],
          ),
        ),
      ),
      if (open)
        for (final own in points) _decide(own),
    ];
  }
}

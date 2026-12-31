import 'package:cupertino_ui/cupertino_ui.dart';

import 'desk.dart';
import 'look.dart';
import 'new.dart';
import 'rows.dart';
import 'words.dart';

/// The menu on the left: what is pinned, the projects with their conversations, and the chats.
class Menu extends StatefulWidget {
  const Menu({
    super.key,
    required this.desk,
    required this.chat,
    required this.open,
    required this.onOpen,
    required this.onProject,
    required this.onSearch,
    required this.onNew,
    required this.onMac,
  });
  final Desk desk;
  final bool chat;

  /// The conversation on the screen.
  final String? open;
  final ValueChanged<String> onOpen;
  final ValueChanged<Project> onProject;
  final VoidCallback onSearch, onNew, onMac;
  @override
  State<Menu> createState() => _MenuState();
}

class _MenuState extends State<Menu> {
  static const _few = 4, _chats = 12;
  final _closed = <String>{};
  final _branches = <String>{};
  final _unfolded = <String>{};
  bool _first = true, _whole = false;

  Desk get _desk => widget.desk;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final all = _desk.conversations.where((own) => own.chat == widget.chat).toList();
    final pinned = _desk.pins.map(_desk.conversation).nonNulls.where(all.contains).toList();
    final used = byUse(_desk).where((own) => all.any((chat) => chat.project == own.id)).toList();
    final chats = all.where((own) => own.chat || !used.any((project) => project.id == own.project)).toList();
    if (_first && used.isNotEmpty) {
      _first = false;
      _unfolded.add(used.first.id);
    }
    final gap = MediaQuery.paddingOf(context);
    return Stack(
      children: [
        ListView(
          padding: EdgeInsets.only(top: gap.top + 60, bottom: gap.bottom + 100, left: 10, right: 10),
          children: [
            if (pinned.isNotEmpty)
              ..._section(look, 'pins', tr('Pinned', 'Épinglés'), [
                for (final own in pinned) _chat(look, own),
              ]),
            if (used.isNotEmpty)
              ..._section(look, 'projects', tr('Projects', 'Projets'), [
                for (final own in used) ..._project(look, own),
              ]),
            if (chats.isNotEmpty)
              ..._section(look, 'chats', widget.chat ? tr('Chats', 'Chats') : tr('Recent', 'Récents'), [
                for (final own in _whole ? chats : chats.take(_chats)) _chat(look, own),
                if (!_whole && chats.length > _chats)
                  _line(
                    look,
                    const SizedBox(width: 20),
                    tr('Show ${chats.length - _chats} more', 'En voir ${chats.length - _chats} de plus'),
                    () => setState(() => _whole = true),
                    soft: true,
                  ),
              ]),
            if (_desk.loaded && all.isEmpty) Nothing(tr('No conversation yet.', 'Aucune conversation.')),
          ],
        ),
        Container(
          padding: EdgeInsets.fromLTRB(22, gap.top + 8, 12, 6),
          color: look.paper,
          child: Row(
            children: [
              Expanded(
                child: Text(
                  widget.chat ? 'Arc' : 'ArcCode',
                  style: const TextStyle(fontSize: 27, letterSpacing: -.5, fontWeight: FontWeight.w700),
                ),
              ),
              Round(CupertinoIcons.search, tr('Search', 'Rechercher'), widget.onSearch),
            ],
          ),
        ),
        Align(alignment: Alignment.bottomCenter, child: _foot(look, gap.bottom)),
      ],
    );
  }

  List<Widget> _section(Look look, String id, String name, List<Widget> rows) {
    final open = !_closed.contains(id);
    return [
      Press(
        onTap: () => setState(() => _closed.remove(id) || _closed.add(id)),
        child: Semantics(
          header: true,
          expanded: open,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(12, 14, 12, 6),
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    name,
                    style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600, color: look.soft),
                  ),
                ),
                _arrow(look, open),
              ],
            ),
          ),
        ),
      ),
      if (open) ...rows,
    ];
  }

  Widget _arrow(Look look, bool open) =>
      Icon(open ? CupertinoIcons.chevron_down : CupertinoIcons.chevron_forward, size: 14, color: look.soft);

  List<Widget> _project(Look look, Project own) {
    final open = _unfolded.contains(own.id);
    final all = _desk.conversations
        .where((chat) => chat.chat == widget.chat && chat.project == own.id)
        .toList();
    // Folded, a project still says what happens in it.
    final waiting = all.any((own) => own.waiting.isNotEmpty);
    final running = all.any((own) => own.running);
    final unread = all.any((own) => own.unread);
    return [
      _line(
        look,
        const Icon(CupertinoIcons.folder, size: 20),
        own.name,
        () => setState(() => _unfolded.remove(own.id) || _unfolded.add(own.id)),
        bold: true,
        after: [
          if (!open) Sign(waiting: waiting, running: running, unread: unread),
          const SizedBox(width: 10),
          _arrow(look, open),
        ],
      ),
      if (open)
        Container(
          margin: const EdgeInsets.only(left: 21),
          decoration: BoxDecoration(
            border: Border(left: BorderSide(color: look.line)),
          ),
          child: Column(
            children: [
              for (final chat in all.take(_few)) _chat(look, chat, inside: true),
              if (all.length > _few)
                _line(
                  look,
                  const SizedBox(width: 9),
                  tr('All ${all.length} conversations', 'Voir les ${all.length} conversations'),
                  () => widget.onProject(own),
                  soft: true,
                ),
            ],
          ),
        ),
    ];
  }

  Widget _chat(Look look, Conversation own, {bool inside = false, int depth = 0}) {
    Widget entry() => depth == 0
        ? _entry(look, own, inside || own.missions.isNotEmpty)
        : _line(look, sign(own), named(own), () => widget.onOpen(own.id));
    if (own.missions.isNotEmpty && !widget.chat) {
      final expanded = _branches.contains(own.id);
      return Column(
        children: [
          Row(
            children: [
              Semantics(
                expanded: expanded,
                child: Round(
                  expanded ? CupertinoIcons.chevron_down : CupertinoIcons.chevron_right,
                  tr('Missions', 'Missions'),
                  () => setState(() => expanded ? _branches.remove(own.id) : _branches.add(own.id)),
                ),
              ),
              Expanded(child: entry()),
            ],
          ),
          if (expanded)
            for (final mission in own.missions)
              Padding(
                padding: EdgeInsets.only(left: depth < 3 ? 24 : 0),
                child: _chat(look, mission, depth: depth + 1),
              ),
        ],
      );
    }
    return entry();
  }

  Widget _entry(Look look, Conversation own, bool inside) {
    final quiet = own.waiting.isEmpty && !own.running && !own.unread;
    return Held(
      onTap: () => widget.onOpen(own.id),
      onHold: (place) => arrange(context, _desk, own, place),
      child: _content(
        look,
        inside
            ? sign(own)
            : SizedBox(
                width: 20,
                child: quiet ? const Icon(CupertinoIcons.chat_bubble, size: 19) : Center(child: sign(own)),
              ),
        named(own),
        lit: own.id == widget.open,
        after: [Text(when(own), style: TextStyle(fontSize: 14, color: look.soft))],
      ),
    );
  }

  Widget _line(
    Look look,
    Widget icon,
    String name,
    VoidCallback onTap, {
    bool bold = false,
    bool soft = false,
    List<Widget> after = const [],
  }) => Press(
    onTap: onTap,
    child: _content(look, icon, name, bold: bold, soft: soft, after: after),
  );

  Widget _content(
    Look look,
    Widget icon,
    String name, {
    bool bold = false,
    bool soft = false,
    bool lit = false,
    List<Widget> after = const [],
  }) => Container(
    constraints: const BoxConstraints(minHeight: 44),
    padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
    decoration: lit ? BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(14)) : null,
    child: Row(
      children: [
        icon,
        const SizedBox(width: 12),
        Expanded(
          child: Text(
            name,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: soft ? 15 : 16,
              height: 1.3,
              color: soft ? look.soft : look.ink,
              fontWeight: bold ? FontWeight.w600 : FontWeight.w500,
            ),
          ),
        ),
        if (after.isNotEmpty) const SizedBox(width: 10),
        ...after,
      ],
    ),
  );

  Widget _foot(Look look, double gap) => Container(
    padding: EdgeInsets.fromLTRB(14, 26, 14, gap + 10),
    decoration: BoxDecoration(
      gradient: LinearGradient(
        begin: Alignment.topCenter,
        end: Alignment.bottomCenter,
        stops: const [0, .35],
        colors: [look.paper.withValues(alpha: 0), look.paper],
      ),
    ),
    child: Row(
      children: [
        Expanded(
          child: Align(
            alignment: Alignment.centerLeft,
            heightFactor: 1,
            child: Press(
              onTap: widget.onMac,
              child: ConstrainedBox(
                constraints: const BoxConstraints(minHeight: 46),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    const Icon(CupertinoIcons.device_laptop, size: 21),
                    const SizedBox(width: 9),
                    Flexible(
                      child: Text(
                        _desk.mac.name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
                      ),
                    ),
                    const SizedBox(width: 9),
                    Reached(_desk),
                  ],
                ),
              ),
            ),
          ),
        ),
        const SizedBox(width: 12),
        Press(
          onTap: widget.onNew,
          child: Container(
            constraints: const BoxConstraints(minHeight: 48),
            padding: const EdgeInsets.fromLTRB(15, 0, 19, 0),
            decoration: BoxDecoration(color: look.ink, borderRadius: BorderRadius.circular(24)),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(CupertinoIcons.square_pencil, size: 20, color: look.paper),
                const SizedBox(width: 8),
                Text(
                  tr('New', 'Nouveau'),
                  style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600, color: look.paper),
                ),
              ],
            ),
          ),
        ),
      ],
    ),
  );
}

/// Whether the Mac answers.
class Reached extends StatelessWidget {
  const Reached(this.desk, {super.key});
  final Desk desk;
  @override
  Widget build(BuildContext context) {
    final open = desk.line == Line.open;
    return Semantics(
      label: open ? tr('connected', 'connecté') : tr('not connected', 'non connecté'),
      child: Container(
        width: 7,
        height: 7,
        decoration: BoxDecoration(shape: BoxShape.circle, color: open ? Look.green : Look.of(context).soft),
      ),
    );
  }
}

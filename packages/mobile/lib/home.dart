import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';

import 'chat.dart';
import 'desk.dart';
import 'look.dart';
import 'new.dart';
import 'notices.dart';
import 'words.dart';

class HomePage extends StatefulWidget {
  const HomePage({super.key, required this.desk, required this.onLeave});
  final Desk desk;
  final VoidCallback onLeave;
  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  static const _few = 5;
  final _search = TextEditingController();
  final _whole = <String>{};

  Desk get _desk => widget.desk;
  late final Notices? _notices = _desk.mac.demo ? null : Notices(_desk.mac, _touched);

  @override
  void initState() {
    super.initState();
    _desk.addListener(_ready);
    _ready();
  }

  void _ready() {
    if (_desk.mac.notifies) _notices?.begin();
  }

  void _touched(String id) {
    Navigator.of(context).popUntil((page) => page.isFirst);
    _open(id);
  }

  @override
  void dispose() {
    _desk.removeListener(_ready);
    _notices?.close();
    _search.dispose();
    super.dispose();
  }

  void _open(String id) => Navigator.of(context).push(
    CupertinoPageRoute<void>(
      builder: (_) => ChatPage(desk: _desk, id: id),
    ),
  );

  Future<void> _new() async {
    final id = await Navigator.of(context)
        .push(CupertinoPageRoute<String>(fullscreenDialog: true, builder: (_) => NewPage(desk: _desk)));
    if (id != null && mounted) _open(id);
  }

  void _mac() => sheet<void>(
    context,
    (context) => Padding(
      padding: const EdgeInsets.fromLTRB(20, 28, 20, 10),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(_desk.mac.name, style: const TextStyle(fontSize: 22, fontWeight: FontWeight.w700)),
          const SizedBox(height: 6),
          Text(
            _desk.mac.demo
                ? tr(
                    'This is a demonstration. Nothing here is real.',
                    'Ceci est une démonstration. Rien ici n’est réel.',
                  )
                : tr(
                    'The agents work on this Mac. It must be on, with ArcCode open.',
                    'Les agents travaillent sur ce Mac. Il doit être allumé, avec ArcCode ouvert.',
                  ),
            style: TextStyle(color: Look.of(context).soft),
          ),
          const SizedBox(height: 22),
          Wide(
            _desk.mac.demo
                ? tr('Leave the demonstration', 'Quitter la démonstration')
                : tr('Disconnect this iPhone', 'Déconnecter cet iPhone'),
            () async {
              Navigator.of(context).pop();
              try {
                if (!_desk.mac.demo) await _desk.mac.ask('POST', '/leave');
              } on Exception {
                // The Mac may be off. Its settings still list this phone, and can remove it.
              }
              widget.onLeave();
            },
          ),
        ],
      ),
    ),
  );

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Scaffold(
      body: ListenableBuilder(
        listenable: Listenable.merge([_desk, _search]),
        builder: (context, _) => Stack(
          children: [
            RefreshIndicator.adaptive(onRefresh: _desk.refresh, child: _list(look)),
            Align(alignment: Alignment.bottomCenter, child: _foot(look)),
          ],
        ),
      ),
    );
  }

  Widget _list(Look look) {
    final words = _search.text.trim().toLowerCase();
    final all = _desk.conversations.where((own) => own.title.toLowerCase().contains(words)).toList();
    final waiting = all.where((own) => own.waiting.isNotEmpty).toList();
    final groups = <String, List<Conversation>>{};
    for (final own in all.where((own) => own.waiting.isEmpty)) {
      final known = _desk.project(own.project);
      groups.putIfAbsent(known == null ? '' : own.project, () => []).add(own);
    }
    final gap = MediaQuery.paddingOf(context);
    return ListView(
      keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
      padding: EdgeInsets.only(top: gap.top + 10, bottom: gap.bottom + 110),
      children: [
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 20),
          child: Align(alignment: Alignment.centerLeft, child: _pill(look)),
        ),
        Padding(
          padding: const EdgeInsets.fromLTRB(20, 14, 20, 0),
          child: Text(
            tr('Conversations', 'Conversations'),
            style: const TextStyle(
              fontSize: 34,
              height: 1.2,
              letterSpacing: -.6,
              fontWeight: FontWeight.w700,
            ),
          ),
        ),
        if (!_desk.loaded && _desk.line != Line.lost)
          const Padding(padding: EdgeInsets.only(top: 120), child: CupertinoActivityIndicator()),
        if (_desk.line == Line.lost) _lost(look),
        if (_desk.loaded && all.isEmpty)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 120, 20, 0),
            child: Text(
              words.isEmpty
                  ? tr('No conversation yet.', 'Aucune conversation pour l’instant.')
                  : tr('Nothing by this name.', 'Rien à ce nom.'),
              textAlign: TextAlign.center,
              style: TextStyle(color: look.soft),
            ),
          ),
        if (waiting.isNotEmpty) ...[
          _title(look, tr('Waiting for you', 'Vous attend')),
          for (final own in waiting) _row(look, own),
        ],
        for (final MapEntry(key: id, value: group) in groups.entries) ...[
          _title(look, _desk.project(id)?.name ?? tr('Others', 'Autres')),
          for (final own in _whole.contains(id) || words.isNotEmpty ? group : group.take(_few))
            _row(look, own),
          if (group.length > _few && !_whole.contains(id) && words.isEmpty)
            Press(
              onTap: () => setState(() => _whole.add(id)),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(41, 12, 20, 12),
                child: Text(
                  tr('Show ${group.length - _few} more', 'En voir ${group.length - _few} de plus'),
                  style: TextStyle(fontSize: 15, color: look.soft),
                ),
              ),
            ),
        ],
      ],
    );
  }

  Widget _pill(Look look) => Press(
    onTap: _mac,
    child: Container(
      constraints: const BoxConstraints(minHeight: 40),
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 6),
      decoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(20)),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          const Icon(CupertinoIcons.device_laptop, size: 18),
          const SizedBox(width: 8),
          Flexible(
            child: Text(
              _desk.mac.name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w500),
            ),
          ),
          const SizedBox(width: 8),
          Semantics(
            label: _desk.line == Line.open
                ? tr('connected', 'connecté')
                : tr('not connected', 'non connecté'),
            child: Container(
              width: 7,
              height: 7,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: _desk.line == Line.open ? Look.green : look.soft,
              ),
            ),
          ),
        ],
      ),
    ),
  );

  Widget _lost(Look look) => Padding(
    padding: const EdgeInsets.fromLTRB(20, 18, 20, 4),
    child: Container(
      padding: const EdgeInsets.all(18),
      decoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(22)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            tr('Your Mac does not answer', 'Votre Mac ne répond pas'),
            style: const TextStyle(fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 4),
          Text(
            tr(
              'It must be awake, with ArcCode open, and connected to the internet or to the same Wi-Fi as this iPhone.',
              'Il doit être réveillé, avec ArcCode ouvert, et connecté à Internet ou au même Wi-Fi que cet iPhone.',
            ),
            style: TextStyle(fontSize: 15, color: look.soft),
          ),
          Press(
            onTap: _desk.retry,
            child: Padding(
              padding: const EdgeInsets.only(top: 12),
              child: Text(
                tr('Try again', 'Réessayer'),
                style: const TextStyle(color: Look.blue, fontWeight: FontWeight.w600),
              ),
            ),
          ),
        ],
      ),
    ),
  );

  Widget _title(Look look, String text) => Padding(
    padding: const EdgeInsets.fromLTRB(20, 22, 20, 2),
    child: Semantics(
      header: true,
      child: Text(
        text,
        style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600, color: look.soft),
      ),
    ),
  );

  Widget _row(Look look, Conversation own) {
    final waits = own.waiting.firstOrNull;
    final under = waits != null
        ? waits.permission
              ? tr('Asks for your approval', 'Demande votre accord')
              : tr('Asks you a question', 'Vous pose une question')
        : own.error ?? own.preview;
    final soft = TextStyle(fontSize: 15, height: 1.35, letterSpacing: -.2, color: look.soft);
    return Press(
      onTap: () => _open(own.id),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 20),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Padding(
              padding: const EdgeInsets.only(top: 18, right: 12),
              child: Sign(waiting: waits != null, running: own.running, unread: own.unread),
            ),
            Expanded(
              child: Container(
                padding: const EdgeInsets.symmetric(vertical: 10),
                decoration: BoxDecoration(
                  border: Border(bottom: BorderSide(color: look.line, width: .5)),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Expanded(
                          child: Text(
                            own.title.isEmpty ? tr('New conversation', 'Nouvelle conversation') : own.title,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(fontWeight: FontWeight.w600),
                          ),
                        ),
                        const SizedBox(width: 10),
                        Text(
                          own.running && waits == null ? tr('working', 'en cours') : ago(own.updated),
                          style: soft,
                        ),
                      ],
                    ),
                    if (under.isNotEmpty)
                      Text(under, maxLines: 1, overflow: TextOverflow.ellipsis, style: soft),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _foot(Look look) => DecoratedBox(
    decoration: BoxDecoration(
      gradient: LinearGradient(
        begin: Alignment.topCenter,
        end: Alignment.bottomCenter,
        stops: const [0, .4],
        colors: [look.paper.withValues(alpha: 0), look.paper],
      ),
    ),
    child: SafeArea(
      top: false,
      minimum: const EdgeInsets.only(bottom: 14),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(20, 34, 20, 0),
        child: Row(
          children: [
            Expanded(
              child: CupertinoTextField(
                controller: _search,
                padding: const EdgeInsets.fromLTRB(0, 14, 14, 14),
                prefix: Padding(
                  padding: const EdgeInsets.only(left: 16, right: 9),
                  child: Icon(CupertinoIcons.search, size: 20, color: look.soft),
                ),
                clearButtonMode: OverlayVisibilityMode.editing,
                placeholder: tr('Search', 'Rechercher'),
                placeholderStyle: TextStyle(color: look.soft),
                style: TextStyle(fontSize: 17, color: look.ink),
                decoration: BoxDecoration(
                  color: look.paper,
                  border: Border.all(color: look.line),
                  borderRadius: BorderRadius.circular(25),
                ),
              ),
            ),
            const SizedBox(width: 12),
            Round(
              CupertinoIcons.square_pencil,
              tr('New conversation', 'Nouvelle conversation'),
              _desk.loaded ? _new : null,
              dark: true,
              size: 50,
            ),
          ],
        ),
      ),
    ),
  );
}

import 'dart:async';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:image_picker/image_picker.dart';
import 'package:material_ui/material_ui.dart';

import 'chat.dart';
import 'desk.dart';
import 'drawer.dart';
import 'look.dart';
import 'new.dart';
import 'notices.dart';
import 'projects.dart';
import 'rows.dart';
import 'todo.dart';
import 'words.dart';

/// The four pages of the app, with the menu on their left.
class HomePage extends StatefulWidget {
  const HomePage({super.key, required this.desk, required this.onLeave});
  final Desk desk;
  final VoidCallback onLeave;
  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> with SingleTickerProviderStateMixin {
  static const _chat = 0, _projects = 1, _code = 2, _todo = 3;
  late final _slide = AnimationController(vsync: this, duration: const Duration(milliseconds: 260));
  late final _start = Beginning(_desk, chat: true);
  late final Notices? _notices = _desk.mac.demo ? null : Notices(_desk.mac, _touched);
  int _tab = _chat;

  /// The conversation in the first page. Without one, it starts a chat.
  String? _open;

  Desk get _desk => widget.desk;

  @override
  void initState() {
    super.initState();
    _desk.addListener(_ready);
    _ready();
  }

  void _ready() {
    if (_desk.mac.notifies) _notices?.begin();
    if (_desk.loaded && _desk.known.isEmpty && !_named) {
      _named = true;
      unawaited(_desk.learn(null));
    }
  }

  bool _named = false;

  void _touched(String id) {
    Navigator.of(context).popUntil((page) => page.isFirst);
    _show(id);
  }

  @override
  void dispose() {
    _desk.removeListener(_ready);
    _notices?.close();
    _start.dispose();
    _slide.dispose();
    super.dispose();
  }

  void _menu(bool open) {
    FocusManager.instance.primaryFocus?.unfocus();
    unawaited(_slide.animateTo(open ? 1 : 0, curve: Curves.easeOutCubic));
  }

  void _show(String? id) {
    setState(() {
      _tab = _chat;
      _open = id;
    });
    _menu(false);
  }

  void _push(String id) => unawaited(
    Navigator.of(context).push(
      CupertinoPageRoute<void>(
        builder: (_) => ChatPage(desk: _desk, id: id),
      ),
    ),
  );

  Future<void> _task([Project? project]) async {
    final id = await Navigator.of(context).push(
      CupertinoPageRoute<String>(
        fullscreenDialog: true,
        builder: (_) => NewPage(desk: _desk, project: project),
      ),
    );
    if (id != null && mounted) _push(id);
  }

  void _project(Project own) => unawaited(
    Navigator.of(context).push(
      CupertinoPageRoute<void>(
        builder: (_) => ProjectPage(desk: _desk, project: own, onOpen: _push, onNew: () => _task(own)),
      ),
    ),
  );

  void _search() => unawaited(
    Navigator.of(context).push(
      CupertinoPageRoute<void>(
        builder: (_) => SearchPage(desk: _desk, onOpen: _push),
      ),
    ),
  );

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
    final size = MediaQuery.sizeOf(context);
    final width = (size.width - 58).clamp(0.0, 360.0);
    return Scaffold(
      resizeToAvoidBottomInset: false,
      body: GestureDetector(
        onHorizontalDragUpdate: (own) => _slide.value += own.primaryDelta! / width,
        onHorizontalDragEnd: (own) {
          final speed = own.primaryVelocity ?? 0;
          _menu(speed.abs() > 300 ? speed > 0 : _slide.value > .5);
        },
        child: AnimatedBuilder(
          animation: _slide,
          child: ListenableBuilder(listenable: _desk, builder: (context, _) => _pages(look)),
          builder: (context, pages) {
            final turn = _slide.value;
            return Stack(
              children: [
                if (turn > 0)
                  Positioned(
                    left: 0,
                    top: 0,
                    bottom: 0,
                    width: width,
                    child: ListenableBuilder(
                      listenable: _desk,
                      builder: (context, _) => Menu(
                        desk: _desk,
                        open: _tab == _chat ? _open : null,
                        onOpen: _show,
                        onProject: (own) {
                          _menu(false);
                          _project(own);
                        },
                        onSearch: () {
                          _menu(false);
                          _search();
                        },
                        onNew: () => _show(null),
                        onMac: _mac,
                      ),
                    ),
                  ),
                Transform.translate(
                  offset: Offset(width * turn, 0),
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      color: look.paper,
                      borderRadius: BorderRadius.circular(48 * turn),
                      boxShadow: [if (turn > 0) const BoxShadow(color: Color(0x1F000000), blurRadius: 34)],
                    ),
                    child: ClipRRect(
                      borderRadius: BorderRadius.circular(48 * turn),
                      child: Stack(
                        children: [
                          ExcludeSemantics(excluding: turn > .5, child: pages),
                          if (turn > 0)
                            Positioned.fill(
                              child: Semantics(
                                label: tr('Close the menu', 'Fermer le menu'),
                                button: true,
                                child: GestureDetector(
                                  onTap: () => _menu(false),
                                  child: ColoredBox(color: look.paper.withValues(alpha: .35 * turn)),
                                ),
                              ),
                            ),
                        ],
                      ),
                    ),
                  ),
                ),
              ],
            );
          },
        ),
      ),
    );
  }

  Widget _pages(Look look) {
    final open = _open;
    if (_tab == _chat && open != null) {
      return ChatPage(
        key: ValueKey(open),
        desk: _desk,
        id: open,
        menu: () => _menu(true),
        onGone: () => _show(null),
      );
    }
    final gap = MediaQuery.paddingOf(context);
    final room = EdgeInsets.only(top: gap.top + 60, bottom: gap.bottom + 170);
    final page = switch (_tab) {
      _projects => ProjectList(desk: _desk, padding: room, onOpen: _project),
      _code => _work(room),
      _todo => TodoList(desk: _desk, padding: room, onOpen: _push),
      _ => _welcome(look),
    };
    return Stack(
      children: [
        Positioned.fill(
          child: _tab == _chat ? page : RefreshIndicator.adaptive(onRefresh: _desk.refresh, child: page),
        ),
        Container(
          color: look.paper,
          padding: EdgeInsets.fromLTRB(16, gap.top + 8, 16, 8),
          child: Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              Round(CupertinoIcons.line_horizontal_3, tr('Menu', 'Menu'), () => _menu(true)),
              if (_tab != _chat) Round(CupertinoIcons.search, tr('Search', 'Rechercher'), _search),
            ],
          ),
        ),
        Align(alignment: Alignment.bottomCenter, child: _bar(look)),
        if (_tab == _code)
          Positioned(
            right: 20,
            bottom: _bottom(gap) + 78,
            child: IntrinsicWidth(
              child: Wide(
                tr('New task', 'Nouvelle tâche'),
                _desk.loaded && _desk.projects.isNotEmpty ? _task : null,
                dark: true,
                icon: CupertinoIcons.plus,
              ),
            ),
          ),
      ],
    );
  }

  static double _bottom(EdgeInsets gap) => gap.bottom > 20 ? gap.bottom - 10 : 14;

  Widget _bar(Look look) {
    final asks = _desk.asks;
    final all = [
      (CupertinoIcons.chat_bubble, tr('Chat', 'Chat')),
      (CupertinoIcons.folder, tr('Projects', 'Projets')),
      (CupertinoIcons.chevron_left_slash_chevron_right, tr('Code', 'Code')),
      (CupertinoIcons.tray, tr('To do', 'À traiter')),
    ];
    return MediaQuery.withClampedTextScaling(
      maxScaleFactor: 1.2,
      child: Container(
        height: 66,
        margin: EdgeInsets.fromLTRB(16, 0, 16, _bottom(MediaQuery.paddingOf(context))),
        padding: const EdgeInsets.all(4),
        decoration: BoxDecoration(
          color: look.paper,
          border: Border.all(color: look.line),
          borderRadius: BorderRadius.circular(33),
          boxShadow: const [BoxShadow(color: Color(0x1C000000), blurRadius: 26, offset: Offset(0, 8))],
        ),
        child: Row(
          children: [
            for (final (at, (icon, name)) in all.indexed)
              Expanded(
                child: Semantics(
                  selected: at == _tab,
                  child: Press(
                    label: at == _todo && asks > 0 ? '$name, $asks' : name,
                    onTap: () => setState(() => _tab = at),
                    child: ExcludeSemantics(
                      child: Container(
                        decoration: BoxDecoration(
                          color: at == _tab ? look.fill : null,
                          borderRadius: BorderRadius.circular(29),
                        ),
                        child: Column(
                          mainAxisAlignment: MainAxisAlignment.center,
                          children: [
                            Badge(
                              isLabelVisible: at == _todo && asks > 0,
                              backgroundColor: Look.yellow,
                              textColor: CupertinoColors.white,
                              label: Text(asks > 99 ? '99+' : '$asks'),
                              child: Icon(icon, size: 22),
                            ),
                            const SizedBox(height: 2),
                            Text(
                              name,
                              maxLines: 1,
                              style: const TextStyle(fontSize: 12, height: 1.3, fontWeight: FontWeight.w600),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }

  /// Where a chat without a project starts.
  Widget _welcome(Look look) {
    final gap = MediaQuery.paddingOf(context);
    final keys = MediaQuery.viewInsetsOf(context).bottom;
    final bottom = _bottom(gap) + 80;
    final starts = [
      (
        CupertinoIcons.globe,
        tr('Search the web', 'Faire une recherche'),
        tr('Search the web for ', 'Cherche sur Internet '),
      ),
      (CupertinoIcons.pencil, tr('Write a text', 'Écrire un texte'), tr('Write ', 'Écris ')),
    ];
    return Padding(
      padding: EdgeInsets.only(top: gap.top + 60, bottom: keys > bottom ? keys + 8 : bottom),
      child: Column(
        children: [
          if (_desk.line == Line.lost) Away(_desk),
          Expanded(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: () => FocusManager.instance.primaryFocus?.unfocus(),
              child: Center(
                child: SingleChildScrollView(
                  padding: const EdgeInsets.symmetric(horizontal: 24),
                  child: Text(
                    tr('What do you want\nto know or do?', 'Que voulez-vous\nsavoir ou faire ?'),
                    textAlign: TextAlign.center,
                    style: const TextStyle(
                      fontSize: 28,
                      height: 1.25,
                      letterSpacing: -.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ),
              ),
            ),
          ),
          ListenableBuilder(
            listenable: _start.draft,
            builder: (context, _) => !_start.draft.empty
                ? const SizedBox()
                : SizedBox(
                    height: 56,
                    child: ListView(
                      scrollDirection: Axis.horizontal,
                      padding: const EdgeInsets.fromLTRB(16, 0, 16, 12),
                      children: [
                        for (final (icon, name, text) in starts)
                          Padding(
                            padding: const EdgeInsets.only(right: 8),
                            child: Pill(name, icon: icon, onTap: () => _start.draft.write(text)),
                          ),
                        Pill(
                          tr('Look at a picture', 'Analyser une photo'),
                          icon: CupertinoIcons.camera,
                          onTap: () => _start.draft.pick(ImageSource.camera),
                        ),
                      ],
                    ),
                  ),
          ),
          Starter(_start, tr('Ask anything', 'Demandez ce que vous voulez'), _show),
        ],
      ),
    );
  }

  /// The conversations of every project.
  Widget _work(EdgeInsets room) {
    final all = _desk.conversations.where((own) => !own.chat).toList();
    return ListView(
      padding: room,
      children: [
        const Name('Code'),
        Padding(
          padding: const EdgeInsets.fromLTRB(20, 6, 20, 4),
          child: Align(
            alignment: Alignment.centerLeft,
            child: Press(
              onTap: _mac,
              child: Container(
                constraints: const BoxConstraints(minHeight: 44),
                padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
                decoration: BoxDecoration(
                  border: Border.all(color: Look.of(context).line),
                  borderRadius: BorderRadius.circular(22),
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    const Icon(CupertinoIcons.device_laptop, size: 20),
                    const SizedBox(width: 9),
                    Flexible(
                      child: Text(
                        _desk.mac.name,
                        style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w500),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Reached(_desk),
                  ],
                ),
              ),
            ),
          ),
        ),
        if (_desk.line == Line.lost) Away(_desk),
        if (!_desk.loaded && _desk.line != Line.lost)
          const Padding(padding: EdgeInsets.only(top: 110), child: CupertinoActivityIndicator()),
        if (_desk.loaded && all.isEmpty)
          Nothing(tr('No conversation in a project yet.', 'Aucune conversation dans un projet.')),
        for (final own in all)
          ChatRow(_desk, own, _push, project: _desk.project(own.project)?.name, key: ValueKey(own.id)),
      ],
    );
  }
}

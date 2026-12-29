import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';

import 'desk.dart';
import 'look.dart';
import 'new.dart';
import 'rows.dart';
import 'words.dart';

String _many(int count) => switch (count) {
  0 => tr('No conversation', 'Aucune conversation'),
  1 => tr('1 conversation', '1 conversation'),
  _ => tr('$count conversations', '$count conversations'),
};

class ProjectList extends StatelessWidget {
  const ProjectList({super.key, required this.desk, required this.padding, required this.onOpen});
  final Desk desk;
  final EdgeInsets padding;
  final ValueChanged<Project> onOpen;

  @override
  Widget build(BuildContext context) {
    final all = byUse(desk);
    // Text in another size needs another height.
    final tall = 88 + MediaQuery.textScalerOf(context).scale(56);
    return CustomScrollView(
      slivers: [
        SliverPadding(
          padding: EdgeInsets.only(top: padding.top),
          sliver: SliverList.list(
            children: [
              Name(tr('Projects', 'Projets')),
              if (desk.line == Line.lost) Away(desk),
              if (!desk.loaded && desk.line != Line.lost)
                const Padding(padding: EdgeInsets.only(top: 110), child: CupertinoActivityIndicator()),
              if (desk.loaded && all.isEmpty)
                Nothing(
                  tr(
                    'No project yet. Open a folder in ArcCode on your Mac.',
                    'Aucun projet. Ouvrez un dossier dans ArcCode sur votre Mac.',
                  ),
                ),
            ],
          ),
        ),
        SliverPadding(
          padding: EdgeInsets.fromLTRB(20, 10, 20, padding.bottom),
          sliver: SliverGrid.builder(
            gridDelegate: SliverGridDelegateWithMaxCrossAxisExtent(
              maxCrossAxisExtent: 240,
              mainAxisExtent: tall,
              crossAxisSpacing: 12,
              mainAxisSpacing: 12,
            ),
            itemCount: all.length,
            itemBuilder: (context, at) => _card(context, all[at]),
          ),
        ),
      ],
    );
  }

  Widget _card(BuildContext context, Project own) {
    final look = Look.of(context);
    final chats = desk.conversations.where((chat) => chat.project == own.id).toList();
    return Press(
      onTap: () => onOpen(own),
      child: Container(
        padding: const EdgeInsets.all(16),
        decoration: BoxDecoration(
          border: Border.all(color: look.line),
          borderRadius: BorderRadius.circular(24),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                const Icon(CupertinoIcons.folder, size: 22),
                const Spacer(),
                if (chats.any((own) => own.waiting.isNotEmpty)) const Sign(waiting: true),
                const SizedBox(width: 6),
                if (chats.any((own) => own.running && own.waiting.isEmpty)) const Working(),
                const SizedBox(width: 6),
                if (chats.any((own) => own.unread)) const Sign(unread: true),
              ],
            ),
            const Spacer(),
            Text(
              own.name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontWeight: FontWeight.w600, height: 1.3),
            ),
            Text(
              _many(chats.length),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(fontSize: 14, height: 1.35, color: look.soft),
            ),
          ],
        ),
      ),
    );
  }
}

/// A project with its conversations.
class ProjectPage extends StatelessWidget {
  const ProjectPage({
    super.key,
    required this.desk,
    required this.project,
    required this.onOpen,
    required this.onNew,
  });
  final Desk desk;
  final Project project;
  final ValueChanged<String> onOpen;
  final VoidCallback onNew;

  @override
  Widget build(BuildContext context) => Scaffold(
    body: SafeArea(
      minimum: const EdgeInsets.only(bottom: 14),
      child: ListenableBuilder(
        listenable: desk,
        builder: (context, _) {
          final all = desk.conversations.where((own) => own.project == project.id).toList();
          return Column(
            children: [
              Head(project.name, under: desk.mac.name),
              Expanded(
                child: ListView(
                  padding: const EdgeInsets.only(bottom: 20),
                  children: [
                    if (desk.line == Line.lost) Away(desk),
                    if (all.isEmpty)
                      Nothing(tr('No conversation yet.', 'Aucune conversation pour l’instant.')),
                    for (final own in all) ChatRow(desk, own, onOpen, key: ValueKey(own.id)),
                  ],
                ),
              ),
              Padding(
                padding: const EdgeInsets.fromLTRB(20, 8, 20, 0),
                child: Wide(tr('New task', 'Nouvelle tâche'), onNew, dark: true, icon: CupertinoIcons.plus),
              ),
            ],
          );
        },
      ),
    ),
  );
}

class SearchPage extends StatefulWidget {
  const SearchPage({super.key, required this.desk, required this.onOpen});
  final Desk desk;
  final ValueChanged<String> onOpen;
  @override
  State<SearchPage> createState() => _SearchPageState();
}

class _SearchPageState extends State<SearchPage> {
  final _text = TextEditingController();

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final desk = widget.desk;
    return Scaffold(
      body: SafeArea(
        bottom: false,
        child: Column(
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
              child: Row(
                children: [
                  Round(CupertinoIcons.chevron_back, tr('Back', 'Retour'), () => Navigator.of(context).pop()),
                  const SizedBox(width: 10),
                  Expanded(
                    child: CupertinoTextField(
                      controller: _text,
                      autofocus: true,
                      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 11),
                      clearButtonMode: OverlayVisibilityMode.editing,
                      placeholder: tr('Search a conversation', 'Rechercher une conversation'),
                      placeholderStyle: TextStyle(color: look.soft),
                      style: TextStyle(fontSize: 17, color: look.ink),
                      decoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(22)),
                    ),
                  ),
                ],
              ),
            ),
            Expanded(
              child: ListenableBuilder(
                listenable: Listenable.merge([desk, _text]),
                builder: (context, _) {
                  final words = _text.text.trim().toLowerCase();
                  final found = desk.conversations.where((own) {
                    final project = desk.project(own.project)?.name ?? '';
                    return '${own.title}\n$project\n${own.preview}'.toLowerCase().contains(words);
                  }).toList();
                  if (found.isEmpty) {
                    return Align(
                      alignment: Alignment.topCenter,
                      child: Nothing(tr('Nothing found.', 'Rien trouvé.')),
                    );
                  }
                  return ListView.builder(
                    keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
                    padding: EdgeInsets.only(bottom: MediaQuery.paddingOf(context).bottom + 20),
                    itemCount: found.length,
                    itemBuilder: (context, at) => ChatRow(
                      desk,
                      found[at],
                      widget.onOpen,
                      project: desk.project(found[at].project)?.name,
                      key: ValueKey(found[at].id),
                    ),
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }
}

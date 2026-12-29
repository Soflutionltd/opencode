import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'composer.dart';
import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'models.dart';
import 'words.dart';

/// A conversation about to start, in a project or without one.
class Beginning extends ChangeNotifier {
  Beginning(this.desk, {this.project, this.chat = false}) {
    if (!chat) {
      final last = desk.conversations.map((own) => desk.project(own.project)).nonNulls.firstOrNull;
      project ??= last ?? desk.projects.firstOrNull;
    }
    desk.addListener(notifyListeners);
  }
  final Desk desk;
  final bool chat;
  final draft = Draft();
  Project? project;
  Choice? _choice;
  bool busy = false;

  /// Kept, so that trying again after a cut makes one conversation and sends one message.
  String _sid = Desk.name('ses'), _message = Desk.name('msg');
  String? _place;
  bool _made = false;

  bool get fixed => _made || busy;

  /// The one the user took, or the one used last.
  Choice? get choice {
    final last = desk.conversations.where((own) => own.chat == chat).firstOrNull;
    return _choice ?? Choice.of((last ?? desk.conversations.firstOrNull)?.model);
  }

  set choice(Choice? own) {
    _choice = own;
    notifyListeners();
  }

  void work(Project own) {
    project = own;
    notifyListeners();
  }

  /// The conversation that started, or null after telling why it did not.
  Future<String?> send(BuildContext context) async {
    if (busy || draft.empty || (!chat && project == null)) return null;
    busy = true;
    notifyListeners();
    await draft.mic.stop();
    HapticFeedback.lightImpact();
    try {
      final place = chat ? _place ??= await desk.scratch() : project!.directory;
      final model = choice;
      if (!_made) await desk.start(_sid, place, model?.json);
      _made = true;
      await desk.send(_sid, _message, draft.words, draft.images);
      final sid = _sid;
      _sid = Desk.name('ses');
      _message = Desk.name('msg');
      _place = null;
      _made = false;
      draft.clear();
      await desk.refresh();
      return sid;
    } on Refused catch (error) {
      if (context.mounted) tell(context, error.message);
    } on Unreachable {
      if (context.mounted) {
        tell(context, tr('Your Mac did not answer. Try again.', 'Votre Mac n’a pas répondu. Réessayez.'));
      }
    } finally {
      busy = false;
      if (!_over) notifyListeners();
    }
    return null;
  }

  bool _over = false;

  @override
  void dispose() {
    _over = true;
    desk.removeListener(notifyListeners);
    draft.dispose();
    super.dispose();
  }
}

/// Where its first message is written.
class Starter extends StatelessWidget {
  const Starter(this.own, this.hint, this.onMade, {super.key, this.autofocus = false});
  final Beginning own;
  final String hint;
  final ValueChanged<String> onMade;
  final bool autofocus;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: own,
    builder: (context, _) {
      final choice = own.choice;
      return Composer(
        draft: own.draft,
        hint: hint,
        autofocus: autofocus,
        busy: own.busy || !own.desk.loaded,
        model: choice == null ? tr('Model', 'Modèle') : title(choice, own.desk.known),
        level: effort(choice?.variant ?? ''),
        onModel: own.fixed
            ? null
            : () async {
                final taken = await pickModel(context, own.desk, own.project?.directory, own.choice);
                if (taken != null && context.mounted) own.choice = taken;
              },
        onSend: () async {
          final sid = await own.send(context);
          if (sid != null && context.mounted) onMade(sid);
        },
      );
    },
  );
}

/// A new task in a project.
class NewPage extends StatefulWidget {
  const NewPage({super.key, required this.desk, this.project});
  final Desk desk;
  final Project? project;
  @override
  State<NewPage> createState() => _NewPageState();
}

class _NewPageState extends State<NewPage> {
  late final _own = Beginning(widget.desk, project: widget.project);

  @override
  void initState() {
    super.initState();
    widget.desk.learn(_own.project?.directory);
  }

  @override
  void dispose() {
    _own.dispose();
    super.dispose();
  }

  Future<void> _pick() async {
    final own = await sheet<Project>(
      context,
      (context) => ConstrainedBox(
        constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * .75),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Head(tr('Project', 'Projet'), closes: true),
            Flexible(
              child: ListView(
                shrinkWrap: true,
                padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
                children: [
                  Block(
                    children: [
                      for (final own in byUse(widget.desk))
                        Press(
                          onTap: () => Navigator.of(context).pop(own),
                          child: ConstrainedBox(
                            constraints: const BoxConstraints(minHeight: 50),
                            child: Row(
                              children: [
                                Expanded(child: Text(own.name, maxLines: 1, overflow: TextOverflow.ellipsis)),
                                if (own.id == _own.project?.id)
                                  const Icon(CupertinoIcons.checkmark, size: 18),
                              ],
                            ),
                          ),
                        ),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
    if (own != null) _own.work(own);
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Scaffold(
      body: SafeArea(
        minimum: const EdgeInsets.only(bottom: 12),
        child: ListenableBuilder(
          listenable: _own,
          builder: (context, _) {
            final name = _own.project?.name ?? '';
            return Column(
              children: [
                Head(tr('New task', 'Nouvelle tâche'), closes: true),
                Expanded(
                  child: Center(
                    child: SingleChildScrollView(
                      padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 12),
                      child: Column(
                        children: [
                          Text(
                            tr('What should be done\nin $name?', 'Que faut-il faire\ndans $name ?'),
                            textAlign: TextAlign.center,
                            style: const TextStyle(
                              fontSize: 28,
                              height: 1.25,
                              letterSpacing: -.5,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                          const SizedBox(height: 24),
                          Press(
                            onTap: _own.fixed ? null : _pick,
                            child: Container(
                              constraints: const BoxConstraints(minHeight: 52),
                              padding: const EdgeInsets.symmetric(horizontal: 16),
                              decoration: BoxDecoration(
                                border: Border.all(color: look.line),
                                borderRadius: BorderRadius.circular(22),
                              ),
                              child: Row(
                                children: [
                                  const Icon(CupertinoIcons.folder, size: 20),
                                  const SizedBox(width: 11),
                                  Text(tr('Project', 'Projet'), style: TextStyle(color: look.soft)),
                                  const SizedBox(width: 16),
                                  Expanded(
                                    child: Text(
                                      name,
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                      textAlign: TextAlign.end,
                                      style: const TextStyle(fontWeight: FontWeight.w500),
                                    ),
                                  ),
                                  const SizedBox(width: 7),
                                  Icon(CupertinoIcons.chevron_down, size: 14, color: look.soft),
                                ],
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
                Starter(
                  _own,
                  tr('Describe the task', 'Décrivez la tâche'),
                  (sid) => Navigator.of(context).pop(sid),
                  autofocus: true,
                ),
              ],
            );
          },
        ),
      ),
    );
  }
}

/// The projects, those used last first.
List<Project> byUse(Desk desk) {
  final order = <String, int>{};
  for (final own in desk.conversations) {
    order.putIfAbsent(own.project, () => order.length);
  }
  int at(Project own) => order[own.id] ?? order.length;
  return [...desk.projects]..sort((a, b) {
    final used = at(a).compareTo(at(b));
    return used != 0 ? used : a.name.toLowerCase().compareTo(b.name.toLowerCase());
  });
}

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:local_auth/local_auth.dart';

import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'words.dart';

/// Makes sure the owner of the phone approves, not someone who found it unlocked.
Future<bool> confirmed(String why) async {
  final lock = LocalAuthentication();
  try {
    if (!(await lock.getAvailableBiometrics()).contains(BiometricType.face)) return false;
    return await lock.authenticate(localizedReason: why, biometricOnly: true);
  } on PlatformException {
    return false;
  } on LocalAuthException {
    return false;
  }
}

/// The bottom of a conversation whose agent asks to do something.
class Approve extends StatefulWidget {
  const Approve({super.key, required this.desk, required this.request, this.why});
  final Desk desk;
  final Json request;
  final String? why;
  @override
  State<Approve> createState() => _ApproveState();
}

class _ApproveState extends State<Approve> {
  bool _busy = false;

  String get _what {
    final command = (widget.request['metadata'] as Json?)?['command'];
    if (command is String) return command;
    final all = (widget.request['resources'] as List? ?? const <dynamic>[]).where((own) => own != '*');
    // A folder comes with the pattern that stands for what it holds.
    if (widget.request['action'] == 'connections') {
      final told = all.map((own) => '$own').toList();
      if (told.isEmpty) return '';
      final account = told.first.replaceFirst(RegExp(r'^\w+ '), '');
      return [account, ...told.skip(1).map(_granted)].join('\n');
    }
    return all.map((own) => '$own'.replaceFirst(RegExp(r'(?<=.)/\*$'), '')).join('\n');
  }

  /// What is done to an account of a connector, which its first resource starts with.
  String get _change {
    final all = widget.request['resources'] as List? ?? const <dynamic>[];
    return all.isEmpty ? '' : '${all.first}'.split(' ').first;
  }

  /// What the account gets, in the words of the owner. Addresses, programs and folders stay as they are.
  static String _granted(String own) => switch (own) {
    'everywhere' => tr(
      'Used in all projects, except those of clients',
      'Utilisé dans tous les projets, sauf ceux de clients',
    ),
    'read only' => tr('Read only', 'Lecture seule'),
    'read and write' => tr('Can read and change things', 'Peut lire et modifier'),
    'all tools' => tr('All its tools', 'Tous ses outils'),
    _ when own.startsWith('key ') => tr('New key: ${own.substring(4)}', 'Nouvelle clé : ${own.substring(4)}'),
    _ when own.startsWith('client ') => tr(
      'New client: ${own.substring(7)}',
      'Nouveau client : ${own.substring(7)}',
    ),
    _ => own,
  };

  String get _title {
    final action = '${widget.request['action']}';
    if ((widget.request['metadata'] as Json?)?['unattended'] == true) {
      return switch (action) {
        'shell' => tr(
          'Allow this automation to run this command each time?',
          'Autoriser cette automatisation à lancer cette commande à chaque fois ?',
        ),
        'external_directory' => tr(
          'Allow this automation to use a folder outside the project?',
          'Autoriser cette automatisation à utiliser un dossier en dehors du projet ?',
        ),
        _ => tr('Allow this automation?', 'Autoriser cette automatisation ?'),
      };
    }
    return switch (action) {
      'shell' => tr('Allow this command on your Mac?', 'Autoriser cette commande sur votre Mac ?'),
      'read' => tr('Allow reading this file?', 'Autoriser la lecture de ce fichier ?'),
      'edit' => tr('Allow this change?', 'Autoriser cette modification ?'),
      'external_directory' => tr(
        'Allow the use of this folder, outside the project?',
        'Autoriser l’utilisation de ce dossier, en dehors du projet ?',
      ),
      'webfetch' => tr('Allow reading this web page?', 'Autoriser la lecture de cette page web ?'),
      'websearch' => tr('Allow a web search?', 'Autoriser une recherche sur Internet ?'),
      'project_message' => tr(
        'Allow this message to another project?',
        'Autoriser ce message à un autre projet ?',
      ),
      'connections' => switch (_change) {
        'add' => tr('Connect this account?', 'Connecter ce compte ?'),
        'remove' => tr('Remove this account?', 'Retirer ce compte ?'),
        'sign_in' => tr(
          'Open the sign-in page of this account?',
          'Ouvrir la page de connexion de ce compte ?',
        ),
        _ => tr('Change this account?', 'Modifier ce compte ?'),
      },
      _ when action.toLowerCase().startsWith('mcphub_') => tr(
        'Allow the use of a connected service?',
        'Autoriser l’utilisation d’un service connecté ?',
      ),
      _ => tr('Allow “${_plain(action)}”?', 'Autoriser « ${_plain(action)} » ?'),
    };
  }

  static String _plain(String action) => action.replaceAll(RegExp(r'[_.-]+'), ' ').trim();

  Future<void> _decide(String decision, [String? why]) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      if (decision == 'once' && !widget.desk.mac.demo && !await confirmed(_title)) return;
      if (!mounted) return;
      HapticFeedback.mediumImpact();
      await widget.desk.decide(widget.request, decision, why);
      await widget.desk.refresh();
    } on Refused catch (error) {
      // Answered on the Mac meanwhile.
      if (error.status == 404) {
        await widget.desk.refresh();
      } else if (mounted) {
        tell(context, error.message);
      }
    } on Unreachable {
      if (mounted) {
        tell(context, tr('Your Mac did not answer. Try again.', 'Votre Mac n’a pas répondu. Réessayez.'));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _explain() async {
    final why = await ask(
      context,
      tr('What should it do instead?', 'Que doit-il faire à la place ?'),
      tr('Refuse', 'Refuser'),
    );
    if (why != null) await _decide('reject', why);
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final why = widget.why;
    return Panel(
      children: [
        Text(
          _title,
          style: const TextStyle(fontSize: 22, height: 1.25, letterSpacing: -.4, fontWeight: FontWeight.w700),
        ),
        if (why != null) Text(why, style: TextStyle(color: look.soft)),
        const SizedBox(height: 14),
        // All of it can be read, however long it is.
        if (_what.isNotEmpty) ...[
          Container(
            constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * .3),
            decoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(14)),
            child: Scrollbar(
              child: SingleChildScrollView(
                primary: true,
                padding: const EdgeInsets.all(14),
                child: SizedBox(
                  width: double.infinity,
                  child: Text(_what, style: const TextStyle(fontFamily: 'Menlo', fontSize: 15, height: 1.45)),
                ),
              ),
            ),
          ),
        ],
        const SizedBox(height: 10),
        Text(
          tr('On ${widget.desk.mac.name}', 'Sur ${widget.desk.mac.name}'),
          style: TextStyle(fontSize: 15, color: look.soft),
        ),
        const SizedBox(height: 14),
        Wide(
          tr('Allow once', 'Autoriser une fois'),
          _busy ? null : () => _decide('once'),
          dark: true,
          icon: CupertinoIcons.lock_shield,
        ),
        const SizedBox(height: 10),
        Wide(tr('Refuse', 'Refuser'), _busy ? null : () => _decide('reject')),
        Press(
          onTap: _busy ? null : _explain,
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 13),
            child: Text(
              tr('Refuse and say why', 'Refuser et expliquer pourquoi'),
              textAlign: TextAlign.center,
              style: TextStyle(fontSize: 15, color: look.soft),
            ),
          ),
        ),
      ],
    );
  }
}

/// Asks for a few words. With [keep], leaving gives what was written too.
Future<String?> ask(
  BuildContext context,
  String title,
  String action, {
  String? now,
  bool keep = false,
}) async {
  final text = TextEditingController(text: now);
  final said = await sheet<String>(
    context,
    (context) => SingleChildScrollView(
      padding: const EdgeInsets.fromLTRB(20, 26, 20, 6),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(title, style: const TextStyle(fontSize: 22, height: 1.25, fontWeight: FontWeight.w700)),
          const SizedBox(height: 14),
          CupertinoTextField(
            controller: text,
            autofocus: true,
            minLines: 3,
            maxLines: 6,
            padding: const EdgeInsets.all(14),
            textCapitalization: TextCapitalization.sentences,
            style: TextStyle(fontSize: 17, color: Look.of(context).ink),
            decoration: BoxDecoration(color: Look.of(context).fill, borderRadius: BorderRadius.circular(18)),
          ),
          const SizedBox(height: 14),
          Wide(action, () => Navigator.of(context).pop(text.text.trim()), dark: true),
        ],
      ),
    ),
  );
  if (said != null || !keep) return said;
  final left = text.text.trim();
  return left.isEmpty || left == now ? null : left;
}

/// The card that takes the place of the text field while the agent waits.
class Panel extends StatelessWidget {
  const Panel({super.key, required this.children});
  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Container(
      margin: const EdgeInsets.fromLTRB(8, 0, 8, 8),
      decoration: BoxDecoration(
        color: look.paper,
        borderRadius: BorderRadius.circular(40),
        border: Border.all(color: look.line),
        boxShadow: const [BoxShadow(color: Color(0x1F000000), blurRadius: 36, offset: Offset(0, -4))],
      ),
      child: PrimaryScrollController(
        controller: ScrollController(),
        child: SafeArea(
          top: false,
          minimum: const EdgeInsets.only(bottom: 14),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(20, 24, 20, 0),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: children,
            ),
          ),
        ),
      ),
    );
  }
}

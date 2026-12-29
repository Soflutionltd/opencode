import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';

import 'approve.dart';
import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'mic.dart';
import 'words.dart';

(String?, String) _split(Json field) => split((field['description'] ?? field['title'] ?? '') as String);

/// The question is the last paragraph of what the agent wrote. The rest explains it, in the
/// conversation.
(String?, String) split(String text) {
  final at = text.trimRight().lastIndexOf('\n\n');
  if (at < 0) return (null, text.trim());
  return (text.substring(0, at).trim(), text.substring(at).trim());
}

String? explanation(Json form) {
  final all = (form['fields'] as List).cast<Json>().map((own) => _split(own).$1).nonNulls;
  return all.isEmpty ? null : all.join('\n\n');
}

/// The bottom of a conversation whose agent asks something.
class Answer extends StatefulWidget {
  const Answer({super.key, required this.desk, required this.form});
  final Desk desk;
  final Json form;
  @override
  State<Answer> createState() => _AnswerState();
}

class _AnswerState extends State<Answer> {
  final _own = TextEditingController();
  late final _mic = Mic(_own);
  final _answer = <String, dynamic>{};
  final _picked = <String>{};
  int _at = 0;
  bool _busy = false;

  List<Json> get _fields => (widget.form['fields'] as List).cast<Json>();

  bool _applies(Json field) {
    if (field['hidden'] == true) return false;
    return (field['when'] as List? ?? const <dynamic>[]).cast<Json>().every((own) {
      final same = _answer[own['key']] == own['value'];
      return own['op'] == 'eq' ? same : !same;
    });
  }

  @override
  void initState() {
    super.initState();
    _own.addListener(() => setState(() {}));
    while (_at < _fields.length - 1 && !_applies(_fields[_at])) {
      _at += 1;
    }
  }

  @override
  void dispose() {
    _mic.dispose();
    _own.dispose();
    super.dispose();
  }

  dynamic _value(Json field) {
    final typed = _own.text.trim();
    switch (field['type']) {
      case 'multiselect':
        final all = [..._picked, if (typed.isNotEmpty) typed];
        return all.isEmpty ? null : all;
      case 'boolean':
        return _picked.isEmpty ? null : _picked.first == 'true';
      case 'number' || 'integer':
        final said = num.tryParse(typed.replaceAll(',', '.'));
        return field['type'] == 'integer' && said is double ? null : said;
      default:
        return typed.isNotEmpty ? typed : _picked.firstOrNull;
    }
  }

  Future<void> _next() async {
    final field = _fields[_at];
    final value = _value(field);
    if (value != null) _answer[field['key'] as String] = value;
    await _mic.stop();
    var next = _at + 1;
    while (next < _fields.length && !_applies(_fields[next])) {
      next += 1;
    }
    if (next < _fields.length) {
      setState(() {
        _at = next;
        _picked.clear();
        _own.clear();
      });
      return;
    }
    setState(() => _busy = true);
    HapticFeedback.mediumImpact();
    try {
      await widget.desk.answer(widget.form, _answer);
      await widget.desk.refresh();
    } on Refused catch (error) {
      if (error.status == 404 || error.status == 409) {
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

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final field = _fields[_at];
    final kind = field['type'] as String;
    final many = kind == 'multiselect';
    final options = kind == 'boolean'
        ? <Json>[
            {'value': 'true', 'label': tr('Yes', 'Oui')},
            {'value': 'false', 'label': tr('No', 'Non')},
          ]
        : (field['options'] as List? ?? const <dynamic>[]).cast<Json>();
    final types = options.isEmpty || field['custom'] == true;
    final last = _at == _fields.length - 1;
    final outside = kind == 'external';
    return Panel(
      children: [
        ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * .5),
          child: SingleChildScrollView(
            primary: true,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (_fields.length > 1)
                  Text('${_at + 1} / ${_fields.length}', style: TextStyle(fontSize: 15, color: look.soft)),
                Text(
                  _split(field).$2,
                  style: const TextStyle(
                    fontSize: 22,
                    height: 1.25,
                    letterSpacing: -.4,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 14),
                for (final (at, own) in options.indexed) _option(look, at, own, many),
                if (outside)
                  Text(
                    tr('This one is answered on the Mac.', 'La réponse se donne sur le Mac.'),
                    style: TextStyle(color: look.soft),
                  )
                else if (types)
                  _typed(look, options.isEmpty, kind),
              ],
            ),
          ),
        ),
        if (!outside) ...[
          const SizedBox(height: 14),
          Wide(
            last ? tr('Answer', 'Répondre') : tr('Next', 'Suivant'),
            _busy || (_value(field) == null && field['required'] != false) ? null : _next,
            dark: true,
          ),
        ],
      ],
    );
  }

  Widget _option(Look look, int at, Json own, bool many) {
    final value = own['value'] as String;
    final on = _picked.contains(value);
    final about = own['description'] as String? ?? '';
    return Padding(
      padding: const EdgeInsets.only(bottom: 9),
      child: Press(
        onTap: () {
          HapticFeedback.selectionClick();
          setState(() {
            if (on) {
              _picked.remove(value);
            } else {
              if (!many) {
                _picked.clear();
                _own.clear();
              }
              _picked.add(value);
            }
          });
        },
        child: Semantics(
          selected: on,
          child: Container(
            padding: EdgeInsets.symmetric(horizontal: on ? 14 : 15, vertical: on ? 10 : 11),
            decoration: BoxDecoration(
              border: Border.all(color: on ? look.ink : look.line, width: on ? 2 : 1),
              borderRadius: BorderRadius.circular(18),
            ),
            child: Row(
              children: [
                Container(
                  width: 28,
                  height: 28,
                  alignment: Alignment.center,
                  decoration: BoxDecoration(
                    color: on ? look.ink : look.fill,
                    borderRadius: BorderRadius.circular(9),
                  ),
                  child: on && many
                      ? Icon(CupertinoIcons.checkmark, size: 15, color: look.paper)
                      : Text(
                          String.fromCharCode(65 + at % 26),
                          style: TextStyle(
                            fontSize: 15,
                            fontWeight: FontWeight.w600,
                            color: on ? look.paper : look.ink,
                          ),
                        ),
                ),
                const SizedBox(width: 13),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(own['label'] as String? ?? value),
                      if (about.isNotEmpty)
                        Text(about, style: TextStyle(fontSize: 15, height: 1.3, color: look.soft)),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _typed(Look look, bool alone, String kind) => CupertinoTextField(
    controller: _own,
    minLines: 1,
    maxLines: 4,
    keyboardType: kind == 'number' || kind == 'integer'
        ? const TextInputType.numberWithOptions(decimal: true, signed: true)
        : null,
    textCapitalization: TextCapitalization.sentences,
    padding: const EdgeInsets.fromLTRB(16, 12, 4, 12),
    placeholder: alone ? tr('Your answer', 'Votre réponse') : tr('Another answer', 'Autre réponse'),
    placeholderStyle: TextStyle(color: look.soft),
    style: TextStyle(fontSize: 17, color: look.ink),
    onChanged: (text) {
      if (text.isNotEmpty && kind == 'string') setState(_picked.clear);
    },
    suffix: MicButton(_mic),
    decoration: BoxDecoration(color: look.fill, borderRadius: BorderRadius.circular(18)),
  );
}

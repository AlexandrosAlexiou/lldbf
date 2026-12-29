import lldb
import logging
from os import path
import subprocess
import codelldb

log = logging.getLogger(__name__)


def __lldb_init_module(debugger, internal_dict):  # pyright: ignore
    try:
        version = lldb.SBDebugger.GetVersionString()
        version_major = int(version[version.find('version ') + 8:].split('.')[0])
    except Exception:
        version_major = 0

    lldb.SBDebugger.SetInternalVariable('target.process.thread.step-avoid-regexp',
                                        '^<?(std|core|alloc)::', debugger.GetInstanceName())

    debugger.HandleCommand("type format add --category Rust --format d 'char' 'signed char'")
    debugger.HandleCommand("type format add --category Rust --format u 'unsigned char'")
    debugger.HandleCommand("type summary add --category Rust --python-function lang_support.rust.char_summary 'char32_t'")

    sysroot = None
    formatters = codelldb.get_config('lang.rust.formatters')
    if formatters is None:
        sysroot = codelldb.get_config('lang.rust.sysroot')
        if sysroot is None:
            toolchain = codelldb.get_config('lang.rust.toolchain')
            if toolchain is not None:
                command = ['rustup', 'run', toolchain, 'rustc', '--print=sysroot']
            else:
                command = ['rustc', '--print=sysroot']

            si = None
            if hasattr(subprocess, 'STARTUPINFO'):
                si = subprocess.STARTUPINFO(dwFlags=subprocess.STARTF_USESHOWWINDOW,  # type: ignore
                                            wShowWindow=subprocess.SW_HIDE)  # type: ignore
            try:
                sysroot = subprocess.check_output(command, startupinfo=si, encoding='utf-8').strip()
            except (OSError, subprocess.CalledProcessError) as err:
                log.exception(f'Could not execute {command}')
                codelldb.debugger_message('Could not locate Rust toolchain', category='stderr')
                return
        formatters = path.join(sysroot, 'lib/rustlib/etc')

    log.info(f'Rust formatters dir: {formatters}')
    lldb_lookup = path.join(formatters, 'lldb_lookup.py')
    lldb_commands = path.join(formatters, 'lldb_commands')
    if not path.isfile(lldb_lookup):
        message = 'Could not find LLDB data formatters in your Rust toolchain.'
        if sysroot and '-msvc' in sysroot:
            message += '  For more information, please visit https://github.com/vadimcn/codelldb/wiki/Windows'
        codelldb.debugger_message(message, category='stderr')
        return

    codelldb.debugger_message('Loading Rust formatters from {}'.format(formatters))
    debugger.HandleCommand("command script import '{}'".format(lldb_lookup))

    if path.isfile(lldb_commands):
        run_lldb_commands(debugger, lldb_commands, version_major)
    else:
        # Rust 1.98 and later, whose own provider for these reads RefCell as if it were a Ref.
        debugger.HandleCommand("type synthetic add --category Rust --python-class lang_support.rust.RefCellProvider "
                               "-x '^core::cell::Ref(Cell|Mut)?<.+>$'")


def run_lldb_commands(debugger, lldb_commands, version_major):
    with open(lldb_commands, 'rt') as f:
        for line in f:
            line = line.strip()
            # On LLDB versions that support recognizer functions, detect this line:
            #   "type synthetic add -l lldb_lookup.synthetic_lookup -x ".*" --category Rust"
            # and add a recognizer function to skip obvious non-Rust types, such as integers and floats.
            if (version_major >= 19 and
                    line.startswith('type synthetic add') and '-x ".*"' in line):
                line = line.replace('-x ".*"', '--recognizer-function lang_support.rust.is_rust_type')
            if line and not line.startswith('#'):
                debugger.HandleCommand(line)


class RefCellProvider:
    '''Shows the content of RefCell, Ref and RefMut; also has the "borrow" count that Rust's summary for them asks for.'''

    def __init__(self, valobj, internal_dict):
        def member(value, *names):
            for name in names:
                value = value.GetNonSyntheticValue().GetChildMemberWithName(name)
            return value

        if '::RefCell<' in valobj.GetNonSyntheticValue().GetTypeName().split(',')[0]:
            value = member(valobj, 'value', 'value')
            borrow = member(valobj, 'borrow', 'value', 'value')
        else:
            pointer = member(valobj, 'value', 'pointer')
            value = pointer.Dereference()
            if not value.IsValid():  # A wide pointer, to a slice for example.
                value = pointer
            borrow = member(valobj, 'borrow', 'borrow', 'value', 'value')
        self.children = [value.Clone('value'), borrow.Clone('borrow')]

    def num_children(self):
        return 1  # Leave out the borrow count, the summary shows it.

    def get_child_index(self, name):
        return {'value': 0, 'borrow': 1}.get(name, -1)

    def get_child_at_index(self, index):
        return self.children[index] if 0 <= index < 2 else None

    def update(self):
        return False

    def has_children(self):
        return True


def is_rust_type(sbtype, internal_dict):
    return sbtype.GetTypeClass() != lldb.eTypeClassBuiltin


def char_summary(valobj, internal_dict):
    v = valobj.GetValueAsUnsigned()
    if v > 0x10FFFF or (0xD800 <= v <= 0xDFFF):
        return f"U+{v:04X} (invalid)"
    ch = chr(v)
    if not ch.isprintable():
        return f"U+{v:04X}"
    return f"U+{v:04X} '{ch}'"

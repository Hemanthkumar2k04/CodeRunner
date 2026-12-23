"""Runs the cells of one notebook. This is the part of kernel.rs inside the container.

Each line on standard input is the code of a cell, as a JSON string. Standard output is
what the cells print, just as it is. Everything else is sent in between, as messages:
see `Message` in kernel.rs. Using a single stream keeps it all in order, including what
is printed by programs that a cell starts.
"""

import base64
import builtins
import io
import json
import os
import signal
import sys

# Keep the cells from reading what the server sends.
commands = os.fdopen(os.dup(0), encoding="utf-8")
os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
os.dup2(1, 2)

# Show plots in the notebook. This must be set before a cell imports matplotlib.
os.environ["MPLBACKEND"] = "module://matplotlib_inline.backend_inline"

from IPython.core.displayhook import DisplayHook
from IPython.core.displaypub import DisplayPublisher
from IPython.core.interactiveshell import InteractiveShell
from traitlets import Type
from traitlets.config import Config


def send(kind, value=None):
    # Linux never splits or mixes writes of up to 4096 bytes. An interrupt cannot cut a
    # message in half either.
    os.write(1, b"\x1b_coderunner:%s\x1b\\" % json.dumps({kind: value}).encode())


def send_text(kind, text):
    for start in range(0, len(text), 300):  # up to 12 bytes each in JSON
        send(kind, text[start : start + 300].encode("utf-8", "replace").decode())


def send_image(image):
    if isinstance(image, bytes):
        image = base64.b64encode(image).decode()
    image = image.replace("\n", "")
    for start in range(0, len(image), 4000):
        send("image_part", image[start : start + 4000])
    send("image_end")


class Output(io.TextIOBase):
    """Stands in for `sys.stdout` and `sys.stderr`. Nothing is held back in a buffer."""

    encoding = "utf-8"

    def __init__(self, number):
        self.number = number

    def writable(self):
        return True

    def fileno(self):
        return self.number

    def write(self, text):
        if not isinstance(text, str):
            raise TypeError(f"write() argument must be str, not {type(text).__name__}")
        if self.number == 2:
            send_text("stderr", text)
        else:
            data = memoryview(text.encode("utf-8", "replace"))
            while data:
                data = data[os.write(1, data) :]
        return len(text)


def show(data):
    """Show a value, given in several formats. HTML is left out on purpose: it would run
    in the page of whoever opens the notebook, with all that they are allowed to do."""
    if data.get("image/png"):
        send_image(data["image/png"])
    elif "text/plain" in data:
        print(data["text/plain"])


class Display(DisplayPublisher):
    def publish(self, data, **_):
        show(data)

    def clear_output(self, wait=False):
        pass


class LastValue(DisplayHook):
    def write_output_prompt(self):
        pass

    def write_format_data(self, format_dict, md_dict=None):
        show(format_dict)

    def finish_displayhook(self):
        pass


class Shell(InteractiveShell):
    display_pub_class = Type(Display)
    displayhook_class = Type(LastValue)
    system = InteractiveShell.system_raw  # for `!command`, without a terminal

    def _showtraceback(self, etype, evalue, stb):
        send_text("error", "\n".join(stb) + "\n")

    def enable_gui(self, gui=None):
        pass  # asked for by `%matplotlib inline`

    def ask_exit(self):
        print("To start afresh, use the button that restarts the kernel.")


class NoInput(RuntimeError):
    def _render_traceback_(self):  # how IPython shows it
        return [str(self)]


def no_input(prompt=""):
    raise NoInput(
        "input() does not work in a notebook. Write the value in the cell instead, "
        'for example: name = "Ada"'
    )


def ignore(*_):
    pass


settings = Config()
settings.HistoryManager.enabled = False
settings.InteractiveShell.colors = "nocolor"
shell = Shell.instance(config=settings)
builtins.input = no_input
sys.stdout = Output(1)
sys.stderr = Output(2)

signal.signal(signal.SIGINT, ignore)

send("ready", os.getpid())
for line in commands:
    try:
        signal.signal(signal.SIGINT, signal.default_int_handler)
        shell.run_cell(json.loads(line), store_history=True)
        signal.signal(signal.SIGINT, ignore)
    except KeyboardInterrupt:
        signal.signal(signal.SIGINT, ignore)
        send_text("error", "KeyboardInterrupt\n")
    send("done")

from .sparq import *  # noqa: F403 - the compiled module lists its names, __version__ too
from .sparq import __all__, __doc__  # noqa: F401


def load_ipython_extension(ipython):
    """``%load_ext sparq``: register the ``%%sparq`` magic. Only this needs IPython."""
    from . import _notebook

    _notebook.load(ipython)

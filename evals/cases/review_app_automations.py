import sys; from pathlib import Path; sys.path.insert(0, str(Path(__file__).parent))
from _replay import *
globals().update(replay("app_automations"))

from ._api import _Operations
from ._client import Client

class Api(_Operations):
    def __init__(self, owner: Client) -> None: ...

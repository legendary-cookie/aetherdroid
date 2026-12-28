"""Zero-dependency Python SDK for the optional Aether Agent subsystem (Apache-2.0)."""

from .client import AetherAgentClient, AetherAgentError

__all__ = ["AetherAgentClient", "AetherAgentError"]
__version__ = "0.9.0"

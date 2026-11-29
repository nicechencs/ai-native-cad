"""Pluggable LLM client abstractions and factory for `cad_agent`."""

from __future__ import annotations

import http.client
import json
import os
import ssl
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from typing import Any, Protocol

DEFAULT_OPENAI_BASE_URL = "https://api.openai.com/v1"
DEFAULT_OPENAI_MODEL = "gpt-4o-mini"
DEFAULT_GEMINI_MODEL = "gemini-2.5-flash"
DEFAULT_ANTHROPIC_BASE_URL = "https://api.anthropic.com"
DEFAULT_ANTHROPIC_MODEL = "claude-sonnet-4-6"
VALID_PROVIDERS: tuple[str, ...] = ("auto", "template", "openai", "gemini", "anthropic")
_LOCAL_HOSTS: frozenset[str] = frozenset({"localhost", "127.0.0.1", "::1", "0.0.0.0"})


class LLMConfigError(ValueError):
    """Raised when LLM provider configuration is invalid or incomplete."""


class LLMRequestError(RuntimeError):
    """Raised when an LLM HTTP request fails or returns a malformed payload."""


@dataclass(slots=True)
class ToolCall:
    """One native tool call requested by the model."""

    name: str
    arguments: dict[str, Any]
    id: str | None = None


@dataclass(slots=True)
class ToolCallResponse:
    """Model text and native calls from a single completion."""

    text: str
    tool_calls: tuple[ToolCall, ...]


class LLMClient(Protocol):
    """Minimal text protocol; native tool support is optional for pluggable backends."""

    def complete(self, system_prompt: str, user_prompt: str) -> str:
        """Return model completion text given system and user prompts."""


@dataclass(slots=True)
class LLMConfig:
    """Configuration for constructing a pluggable `LLMClient`."""

    provider: str = "auto"
    model: str | None = None
    base_url: str | None = None
    api_key: str | None = field(default=None, repr=False)
    temperature: float = 0.1
    timeout_sec: float = 60.0


@dataclass(slots=True)
class ResolvedLLMInfo:
    """Safe, non-sensitive metadata describing the resolved LLM backend."""

    provider: str
    model: str | None = None
    base_url: str | None = None
    used_llm: bool = False

    def to_dict(self) -> dict[str, Any]:
        return {
            "provider": self.provider,
            "model": self.model,
            "base_url": self.base_url,
            "used_llm": self.used_llm,
        }


def _clean_opt(value: str | None) -> str | None:
    if value is None:
        return None
    stripped = value.strip()
    return stripped if stripped else None


def _is_local_base_url(base_url: str) -> bool:
    try:
        parsed = urllib.parse.urlparse(base_url)
    except ValueError:
        return False
    host = (parsed.hostname or "").strip().lower()
    if not host:
        return False
    return host in _LOCAL_HOSTS or host.endswith(".local")


def _extract_image_mime_and_base64(img: Any) -> tuple[str, str]:
    """Extract `(mime_type, data_base64)` from a dict or dataclass image block."""
    if isinstance(img, dict):
        mime_type = str(img.get("mime_type") or "image/png").strip() or "image/png"
        data_base64 = str(img.get("data_base64") or img.get("data") or "").strip()
    else:
        mime_type = str(getattr(img, "mime_type", None) or "image/png").strip() or "image/png"
        data_base64 = str(
            getattr(img, "data_base64", None) or getattr(img, "data", None) or ""
        ).strip()
    return mime_type, data_base64


def _post_json(
    *,
    url: str,
    body: dict[str, Any],
    headers: dict[str, str],
    provider: str,
    api_key: str,
    timeout_sec: float,
) -> dict[str, Any]:
    req = urllib.request.Request(
        url,
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json", **headers},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout_sec) as resp:
            raw_body = resp.read().decode("utf-8", errors="replace")
        payload = json.loads(raw_body)
    except urllib.error.HTTPError as exc:
        detail = f"{provider} API returned HTTP {exc.code}: {exc.reason}"
        raise LLMRequestError(_redact_key(detail, api_key)) from exc
    except (
        urllib.error.URLError,
        http.client.HTTPException,
        TimeoutError,
        ssl.SSLError,
        OSError,
        json.JSONDecodeError,
    ) as exc:
        detail = f"{provider} API request failed: {exc}"
        raise LLMRequestError(_redact_key(detail, api_key)) from exc

    if not isinstance(payload, dict):
        raise LLMRequestError(f"{provider} response payload must be a JSON object")
    return payload


def _redact_key(detail: str, api_key: str) -> str:
    return detail.replace(api_key, "***") if api_key else detail


def _parse_tool_call(provider: str, name: Any, arguments: Any, call_id: Any) -> ToolCall:
    if not isinstance(name, str) or not name.strip() or not isinstance(arguments, dict):
        raise LLMRequestError(f"{provider} response contained a malformed tool call")
    if call_id is not None and not isinstance(call_id, str):
        raise LLMRequestError(f"{provider} response contained a malformed tool call ID")
    return ToolCall(name=name, arguments=arguments, id=call_id)


class OpenAICompatibleClient:
    """Zero-dependency OpenAI / vLLM / DeepSeek REST client via `urllib.request`."""

    def __init__(
        self,
        *,
        model: str = DEFAULT_OPENAI_MODEL,
        api_key: str | None = None,
        base_url: str = DEFAULT_OPENAI_BASE_URL,
        temperature: float = 0.1,
        timeout_sec: float = 60.0,
    ) -> None:
        self.model = model
        self.api_key = (
            api_key if api_key is not None else os.environ.get("OPENAI_API_KEY", "")
        )
        self.base_url = base_url.rstrip("/")
        self.temperature = temperature
        self.timeout_sec = timeout_sec

    def __repr__(self) -> str:
        return (
            f"OpenAICompatibleClient(model={self.model!r}, base_url={self.base_url!r}, "
            f"temperature={self.temperature!r}, timeout_sec={self.timeout_sec!r})"
        )

    def _send_chat_request(
        self,
        system_prompt: str,
        user_content: str | list[dict[str, Any]],
        tools: list[dict[str, Any]] | None = None,
    ) -> ToolCallResponse:
        body = {
            "model": self.model,
            "temperature": self.temperature,
            "messages": [
                {"role": "system", "content": system_prompt},
                {"role": "user", "content": user_content},
            ],
        }
        if tools:
            body["tools"] = [{"type": "function", "function": tool} for tool in tools]
            body["tool_choice"] = "auto"
        headers = {"Authorization": f"Bearer {self.api_key}"} if self.api_key else {}
        payload = _post_json(
            url=f"{self.base_url}/chat/completions",
            body=body,
            headers=headers,
            provider="OpenAI-compatible",
            api_key=self.api_key,
            timeout_sec=self.timeout_sec,
        )
        choices = payload.get("choices")
        if not isinstance(choices, list) or not choices or not isinstance(choices[0], dict):
            raise LLMRequestError("OpenAI-compatible response missing choices[0]")
        message = choices[0].get("message")
        if not isinstance(message, dict):
            raise LLMRequestError("OpenAI-compatible response missing choices[0].message")
        content = message.get("content")
        text = content if isinstance(content, str) else ""
        calls: list[ToolCall] = []
        raw_calls = message.get("tool_calls") if tools is not None else None
        if raw_calls is not None:
            if not isinstance(raw_calls, list):
                raise LLMRequestError("OpenAI-compatible response tool_calls must be an array")
            for raw_call in raw_calls:
                function = raw_call.get("function") if isinstance(raw_call, dict) else None
                if not isinstance(function, dict):
                    raise LLMRequestError("OpenAI-compatible response missing tool call function")
                arguments = function.get("arguments")
                if isinstance(arguments, str):
                    try:
                        arguments = json.loads(arguments)
                    except json.JSONDecodeError as exc:
                        raise LLMRequestError(
                            "OpenAI-compatible response contained invalid tool arguments JSON"
                        ) from exc
                calls.append(
                    _parse_tool_call(
                        "OpenAI-compatible", function.get("name"), arguments, raw_call.get("id")
                    )
                )
        if not calls and not text.strip():
            raise LLMRequestError(
                "OpenAI-compatible response missing non-empty text in choices[0].message.content"
            )
        return ToolCallResponse(text=text, tool_calls=tuple(calls))

    @staticmethod
    def _user_content(user_prompt: str, images: list[Any] | None) -> str | list[dict[str, Any]]:
        if not images:
            return user_prompt
        user_content: list[dict[str, Any]] = [{"type": "text", "text": user_prompt}]
        for img in images:
            mime_type, data_base64 = _extract_image_mime_and_base64(img)
            user_content.append(
                {
                    "type": "image_url",
                    "image_url": {"url": f"data:{mime_type};base64,{data_base64}"},
                }
            )
        return user_content

    def complete(self, system_prompt: str, user_prompt: str) -> str:
        return self._send_chat_request(system_prompt, user_prompt).text

    def complete_multimodal(
        self,
        system_prompt: str,
        user_prompt: str,
        images: list[Any],
    ) -> str:
        if not images:
            return self.complete(system_prompt, user_prompt)
        return self._send_chat_request(system_prompt, self._user_content(user_prompt, images)).text

    def complete_with_tools(
        self,
        *,
        system: str,
        user: str,
        images: list[Any] | None = None,
        tools: list[dict[str, Any]],
    ) -> ToolCallResponse:
        return self._send_chat_request(system, self._user_content(user, images), tools)


class GeminiRestClient:
    """Zero-dependency Gemini REST API client via `urllib.request`."""

    def __init__(
        self,
        *,
        model: str = DEFAULT_GEMINI_MODEL,
        api_key: str | None = None,
        temperature: float = 0.1,
        timeout_sec: float = 60.0,
    ) -> None:
        self.model = model
        self.api_key = (
            api_key if api_key is not None else os.environ.get("GEMINI_API_KEY", "")
        )
        self.temperature = temperature
        self.timeout_sec = timeout_sec

    def __repr__(self) -> str:
        return (
            f"GeminiRestClient(model={self.model!r}, "
            f"temperature={self.temperature!r}, timeout_sec={self.timeout_sec!r})"
        )

    def _send_generate_request(
        self,
        system_prompt: str,
        user_parts: list[dict[str, Any]],
        tools: list[dict[str, Any]] | None = None,
    ) -> ToolCallResponse:
        body = {
            "systemInstruction": {"parts": [{"text": system_prompt}]},
            "contents": [{"role": "user", "parts": user_parts}],
            "generationConfig": {"temperature": self.temperature},
        }
        if tools:
            declarations = [
                {
                    "name": tool["name"],
                    "description": tool["description"],
                    "parametersJsonSchema": tool["parameters"],
                }
                for tool in tools
            ]
            body["tools"] = [{"functionDeclarations": declarations}]
        headers = {"x-goog-api-key": self.api_key} if self.api_key else {}
        payload = _post_json(
            url=(
                f"https://generativelanguage.googleapis.com/v1beta/models/"
                f"{self.model}:generateContent"
            ),
            body=body,
            headers=headers,
            provider="Gemini",
            api_key=self.api_key,
            timeout_sec=self.timeout_sec,
        )
        candidates = payload.get("candidates")
        if not isinstance(candidates, list) or not candidates or not isinstance(candidates[0], dict):
            prompt_feedback = payload.get("promptFeedback")
            detail = f"Gemini response missing candidates (promptFeedback={prompt_feedback!r})"
            raise LLMRequestError(_redact_key(detail, self.api_key))
        candidate = candidates[0]
        content = candidate.get("content")
        parts = content.get("parts") if isinstance(content, dict) else None
        finish_reason = _redact_key(repr(candidate.get("finishReason")), self.api_key)
        if not isinstance(parts, list) or not parts:
            raise LLMRequestError(
                f"Gemini response missing content parts (finishReason={finish_reason})"
            )
        texts: list[str] = []
        calls: list[ToolCall] = []
        for part in parts:
            if not isinstance(part, dict):
                continue
            if tools is not None and "functionCall" in part:
                function = part["functionCall"]
                if not isinstance(function, dict):
                    raise LLMRequestError("Gemini response contained a malformed functionCall")
                calls.append(
                    _parse_tool_call(
                        "Gemini", function.get("name"), function.get("args", {}), function.get("id")
                    )
                )
            if (tools is None or not part.get("thought")) and isinstance(part.get("text"), str):
                texts.append(part["text"])
        text = "".join(texts)
        if not calls and not text.strip():
            raise LLMRequestError(
                f"Gemini response contained no text content (finishReason={finish_reason})"
            )
        return ToolCallResponse(text=text, tool_calls=tuple(calls))

    @staticmethod
    def _user_parts(user_prompt: str, images: list[Any] | None) -> list[dict[str, Any]]:
        user_parts: list[dict[str, Any]] = [{"text": user_prompt}]
        for img in images or ():
            mime_type, data_base64 = _extract_image_mime_and_base64(img)
            user_parts.append(
                {
                    "inline_data": {
                        "mime_type": mime_type,
                        "data": data_base64,
                    }
                }
            )
        return user_parts

    def complete(self, system_prompt: str, user_prompt: str) -> str:
        return self._send_generate_request(system_prompt, self._user_parts(user_prompt, None)).text

    def complete_multimodal(
        self,
        system_prompt: str,
        user_prompt: str,
        images: list[Any],
    ) -> str:
        if not images:
            return self.complete(system_prompt, user_prompt)
        return self._send_generate_request(system_prompt, self._user_parts(user_prompt, images)).text

    def complete_with_tools(
        self,
        *,
        system: str,
        user: str,
        images: list[Any] | None = None,
        tools: list[dict[str, Any]],
    ) -> ToolCallResponse:
        return self._send_generate_request(system, self._user_parts(user, images), tools)


class AnthropicRestClient:
    """Zero-dependency Anthropic Messages API client via `urllib.request`."""

    def __init__(
        self,
        *,
        model: str = DEFAULT_ANTHROPIC_MODEL,
        api_key: str | None = None,
        base_url: str = DEFAULT_ANTHROPIC_BASE_URL,
        temperature: float = 0.1,
        timeout_sec: float = 60.0,
    ) -> None:
        self.model = model
        self.api_key = (
            api_key if api_key is not None else os.environ.get("ANTHROPIC_API_KEY", "")
        )
        self.base_url = base_url.rstrip("/")
        self.temperature = temperature
        self.timeout_sec = timeout_sec

    def __repr__(self) -> str:
        return (
            f"AnthropicRestClient(model={self.model!r}, base_url={self.base_url!r}, "
            f"temperature={self.temperature!r}, timeout_sec={self.timeout_sec!r})"
        )

    def _send_messages_request(
        self,
        system_prompt: str,
        user_content: str | list[dict[str, Any]],
        tools: list[dict[str, Any]] | None = None,
    ) -> ToolCallResponse:
        body = {
            "model": self.model,
            "max_tokens": 4096,
            "temperature": self.temperature,
            "system": system_prompt,
            "messages": [{"role": "user", "content": user_content}],
        }
        if tools:
            body["tools"] = [
                {
                    "name": tool["name"],
                    "description": tool["description"],
                    "input_schema": tool["parameters"],
                }
                for tool in tools
            ]
        headers = {"anthropic-version": "2023-06-01"}
        if self.api_key:
            headers["x-api-key"] = self.api_key
        path = "/messages" if self.base_url.endswith("/v1") else "/v1/messages"
        payload = _post_json(
            url=f"{self.base_url}{path}",
            body=body,
            headers=headers,
            provider="Anthropic",
            api_key=self.api_key,
            timeout_sec=self.timeout_sec,
        )
        content = payload.get("content")
        if not isinstance(content, list) or not content:
            raise LLMRequestError("Anthropic response missing content blocks")
        texts: list[str] = []
        calls: list[ToolCall] = []
        for block in content:
            if not isinstance(block, dict):
                continue
            block_type = block.get("type")
            if block_type == "text" and isinstance(block.get("text"), str):
                texts.append(block["text"])
            elif tools is not None and block_type == "tool_use":
                calls.append(
                    _parse_tool_call(
                        "Anthropic", block.get("name"), block.get("input"), block.get("id")
                    )
                )
        text = "".join(texts)
        if not calls and not text.strip():
            raise LLMRequestError("Anthropic response contained no text content")
        return ToolCallResponse(text=text, tool_calls=tuple(calls))

    @staticmethod
    def _user_content(user_prompt: str, images: list[Any] | None) -> str | list[dict[str, Any]]:
        if not images:
            return user_prompt
        content: list[dict[str, Any]] = [{"type": "text", "text": user_prompt}]
        for img in images:
            mime_type, data_base64 = _extract_image_mime_and_base64(img)
            content.append(
                {
                    "type": "image",
                    "source": {"type": "base64", "media_type": mime_type, "data": data_base64},
                }
            )
        return content

    def complete(self, system_prompt: str, user_prompt: str) -> str:
        return self._send_messages_request(system_prompt, user_prompt).text

    def complete_multimodal(
        self,
        system_prompt: str,
        user_prompt: str,
        images: list[Any],
    ) -> str:
        if not images:
            return self.complete(system_prompt, user_prompt)
        return self._send_messages_request(system_prompt, self._user_content(user_prompt, images)).text

    def complete_with_tools(
        self,
        *,
        system: str,
        user: str,
        images: list[Any] | None = None,
        tools: list[dict[str, Any]],
    ) -> ToolCallResponse:
        return self._send_messages_request(system, self._user_content(user, images), tools)


def _resolve_auto_provider(config: LLMConfig) -> str:
    # Request-level explicit base_url or api_key takes precedence over environment CAD_AGENT_PROVIDER.
    explicit_base_url = _clean_opt(config.base_url)
    if explicit_base_url is not None:
        if "generativelanguage.googleapis.com" in explicit_base_url.lower():
            return "gemini"
        try:
            host = urllib.parse.urlparse(explicit_base_url).hostname
        except ValueError:
            host = None
        if host == "api.anthropic.com":
            return "anthropic"
        return "openai"

    explicit_key = _clean_opt(config.api_key)
    if explicit_key is not None:
        model_hint = (_clean_opt(config.model) or "").lower()
        if model_hint.startswith("gemini"):
            return "gemini"
        if model_hint.startswith("claude-") or explicit_key.startswith("sk-ant-"):
            return "anthropic"
        return "openai"

    env_provider = _clean_opt(os.environ.get("CAD_AGENT_PROVIDER"))
    if env_provider is not None:
        normalized = env_provider.lower()
        if normalized not in VALID_PROVIDERS:
            raise LLMConfigError(
                f"Invalid CAD_AGENT_PROVIDER={env_provider!r}. "
                f"Expected one of: {', '.join(VALID_PROVIDERS)}."
            )
        if normalized != "auto":
            return normalized

    if _clean_opt(os.environ.get("OPENAI_API_KEY")) is not None:
        return "openai"
    if _clean_opt(os.environ.get("GEMINI_API_KEY")) is not None:
        return "gemini"
    if _clean_opt(os.environ.get("ANTHROPIC_API_KEY")) is not None:
        return "anthropic"
    return "template"


def create_llm_client(
    config: LLMConfig | None = None,
) -> tuple[LLMClient | None, dict[str, Any]]:
    """Resolve configuration and instantiate a pluggable `LLMClient` (or None for template mode)."""
    cfg = config if config is not None else LLMConfig()
    requested_provider = (_clean_opt(cfg.provider) or "auto").lower()
    if requested_provider not in VALID_PROVIDERS:
        raise LLMConfigError(
            f"Unsupported LLM provider {cfg.provider!r}. "
            f"Expected one of: {', '.join(VALID_PROVIDERS)}."
        )

    resolved_provider = (
        _resolve_auto_provider(cfg) if requested_provider == "auto" else requested_provider
    )

    if resolved_provider == "template":
        info = ResolvedLLMInfo(
            provider="template",
            model=None,
            base_url=None,
            used_llm=False,
        )
        return None, info.to_dict()

    if resolved_provider == "openai":
        api_key = _clean_opt(cfg.api_key) or _clean_opt(os.environ.get("OPENAI_API_KEY"))
        base_url = (
            _clean_opt(cfg.base_url)
            or _clean_opt(os.environ.get("OPENAI_BASE_URL"))
            or DEFAULT_OPENAI_BASE_URL
        ).rstrip("/")
        model = (
            _clean_opt(cfg.model)
            or _clean_opt(os.environ.get("OPENAI_MODEL"))
            or DEFAULT_OPENAI_MODEL
        )
        if not api_key and not _is_local_base_url(base_url):
            raise LLMConfigError(
                "OpenAI provider requires an API key (set OPENAI_API_KEY or pass api_key), "
                "unless using a local base_url such as http://localhost:8000/v1 or http://127.0.0.1:8000/v1."
            )
        client = OpenAICompatibleClient(
            model=model,
            api_key=api_key or "",
            base_url=base_url,
            temperature=cfg.temperature,
            timeout_sec=cfg.timeout_sec,
        )
        info = ResolvedLLMInfo(
            provider="openai",
            model=model,
            base_url=base_url,
            used_llm=True,
        )
        return client, info.to_dict()

    if resolved_provider == "gemini":
        api_key = _clean_opt(cfg.api_key) or _clean_opt(os.environ.get("GEMINI_API_KEY"))
        model = (
            _clean_opt(cfg.model)
            or _clean_opt(os.environ.get("GEMINI_MODEL"))
            or DEFAULT_GEMINI_MODEL
        )
        if not api_key:
            raise LLMConfigError(
                "Gemini provider requires an API key (set GEMINI_API_KEY or pass api_key)."
            )
        client = GeminiRestClient(
            model=model,
            api_key=api_key,
            temperature=cfg.temperature,
            timeout_sec=cfg.timeout_sec,
        )
        info = ResolvedLLMInfo(
            provider="gemini",
            model=model,
            base_url=None,
            used_llm=True,
        )
        return client, info.to_dict()

    if resolved_provider == "anthropic":
        api_key = _clean_opt(cfg.api_key) or _clean_opt(os.environ.get("ANTHROPIC_API_KEY"))
        if not api_key:
            raise LLMConfigError(
                "Anthropic provider requires an API key (set ANTHROPIC_API_KEY or pass api_key)."
            )
        base_url = (
            _clean_opt(cfg.base_url)
            or _clean_opt(os.environ.get("ANTHROPIC_BASE_URL"))
            or DEFAULT_ANTHROPIC_BASE_URL
        ).rstrip("/")
        model = (
            _clean_opt(cfg.model)
            or _clean_opt(os.environ.get("ANTHROPIC_MODEL"))
            or DEFAULT_ANTHROPIC_MODEL
        )
        client = AnthropicRestClient(
            model=model,
            api_key=api_key,
            base_url=base_url,
            temperature=cfg.temperature,
            timeout_sec=cfg.timeout_sec,
        )
        info = ResolvedLLMInfo(
            provider="anthropic",
            model=model,
            base_url=base_url,
            used_llm=True,
        )
        return client, info.to_dict()

    raise LLMConfigError(f"Unhandled LLM provider: {resolved_provider!r}")

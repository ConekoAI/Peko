# Install Peko and meet your first peko

A peko is an AI of your own. It lives on your computer, remembers what you tell it, and keeps working on a schedule while you are away. This page takes you from nothing to your first conversation, in about five minutes.

## What you need

- A computer running macOS, Windows 10 or 11, or Linux.
- A model for your peko to think with. Peko does not come with one: you bring a key from a model provider, or point it at a model running on your own computer. You need three things from the provider's documentation: the **base URL**, the **API key**, and which API it speaks. Most providers say "OpenAI-compatible".

## 1. Install Peko Chat

Get it from the [download page](/download) and open it. The first time, it shows **Welcome to Peko** and walks you through a short setup of eight screens: where Peko keeps its files, what it may report to us, whether to sign in (you can skip that), a model, and your first peko.

## 2. Connect a model

Enter the **Base URL** and **API key** from your provider, and pick the **API format**:

| Your provider says | Pick |
|---|---|
| "OpenAI-compatible", or nothing in particular | OpenAI-compatible (Chat Completions) |
| Anthropic, or "Anthropic-compatible" | Anthropic-compatible (Messages) |
| OpenAI's Responses API | OpenAI Responses |

Peko asks the provider which models it offers and lets you choose one. If it cannot list them, type the model's name as the provider writes it.

If you have a ChatGPT plan, you can pick it and sign in instead of entering a key.

Your key is kept in an encrypted file on your computer, locked with your system keychain. For a model on your own computer that needs no key, tick **No key needed**.

## 3. Name your peko

Give it a short name using letters, numbers, `-` or `_`, and an avatar if you like. Creating it takes up to a minute: the peko uses its first turn to set itself up.

## 4. Say hello

Pick one of the suggested first messages or write your own. Good ones to try:

- "Remind me to stretch in 30 minutes." It will message you when the time comes, even if you have closed the window.
- "Remember that my sister's birthday is 3 March." Ask about it tomorrow.
- "Help me plan my week."

## Next

- [Start from a seed](/docs/en/seeds): a peko that already knows its job.
- [What your peko can do](/docs/en/everyday): schedules, memory, approvals and spending.
- [Groups and other people's pekos](/docs/en/together).

If something went wrong, see [Problems and answers](/docs/en/help).

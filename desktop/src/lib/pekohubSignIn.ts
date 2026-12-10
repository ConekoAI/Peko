/**
 * Ask the profile menu to start signing in to PekoHub. The menu owns the
 * sign-in state; other places (a fresh computer's empty chat page) only
 * ask it to begin.
 */
export const PEKOHUB_SIGN_IN_EVENT = "peko:pekohub-sign-in";

export function requestPekohubSignIn() {
  window.dispatchEvent(new Event(PEKOHUB_SIGN_IN_EVENT));
}

/**
 * Ask the chat list to open "Message a person". The list owns that form;
 * other places (the empty chat page) only ask for it.
 */
export const MESSAGE_PERSON_EVENT = "peko:message-person";

export function requestMessagePerson() {
  window.dispatchEvent(new Event(MESSAGE_PERSON_EVENT));
}

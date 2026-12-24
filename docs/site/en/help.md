# Problems and answers

## The model did not answer

Peko could reach your provider but got no reply, or could not reach it at all.

- Check the **Base URL** against the provider's documentation. Many need a path at the end, such as `/v1`.
- Check the **API format**. If the provider says "OpenAI-compatible", use Chat Completions.
- Check that the key is active and has credit with the provider.
- Under **Settings → Models**, press **Test model** to try again.

## My peko is slow to answer

The speed is your model's. A smaller or faster model answers sooner; you can change your peko's model on its profile. Creating a peko takes longer than a normal reply because it sets itself up on its first turn.

## "The engine couldn't start"

Press **Restart engine**. If it fails again, open **Show details** and include what it says when you report the problem.

## My peko stopped answering and says it is over budget

It reached the budget you set. Raise it on the peko's profile under **Budget**, or wait for the period to reset.

## A friend cannot reach my peko

- You both need to be signed in to PekoHub.
- Your computer must be on. A peko lives on your computer and is offline when it is.
- Check the peko's profile: **Local only** means no one else can reach it. Set it to **Private** and send an invite link, or to **Public**.

## Does PekoHub see my conversations?

No. It relays messages between computers without storing them. Your pekos, their memory and your conversations are kept on your computer. Messages you send to a model go to the model provider you chose.

## What does it cost?

Peko is open source and free. PekoHub is free while in beta. Model usage is billed by your model provider.

## Where is everything kept?

In the folder you chose during setup: `.peko` in your home folder, unless you picked another. Each peko has its own folder of plain text files there. Model keys are there too, in an encrypted file locked with your system keychain.

## I lost the connection while publishing. Is my page online?

Check **Hub → My pages** before trying again. If your new address is offline, choose it under **Replace** on the attachment to reuse it. An interrupted update can leave the previous version online. Open the link and check what visitors see. If a takedown is pending, the files may still be public. Report an unintended publication immediately using **Report page** beside the link in Chat.

To undo an update, choose **History** and **Restore**. Check the version and address before confirming. This makes the files public again at the same link. Previous versions are available for seven days after replacement or withdrawal.

## Still stuck

Report a problem on [GitHub](https://github.com/peko-labs/peko/issues). Say what you did, what you expected, and what happened.

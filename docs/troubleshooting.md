# Tidewise troubleshooting

This file is installed with Tidewise at `/usr/share/doc/tidewise/troubleshooting.md`. On a text console you can
read it with `more` and that path: Space turns the page, `q` quits.

- [The screen is black after choosing Restart while Tidewise was working](#the-screen-is-black-after-choosing-restart-while-tidewise-was-working)
- [Tidewise couldn't tell whether a job finished, or its job stopped reporting](#tidewise-couldnt-tell-whether-a-job-finished-or-its-job-stopped-reporting)
- [A package is half-written after the disk was full](#a-package-is-half-written-after-the-disk-was-full)
- [pacman's lock was left behind](#pacmans-lock-was-left-behind)
- [The list of trusted keys is out of date](#the-list-of-trusted-keys-is-out-of-date)
- [Your password is refused after a few tries](#your-password-is-refused-after-a-few-tries)
- [Tidewise couldn't ask for your password](#tidewise-couldnt-ask-for-your-password)
- [The password window opened behind Tidewise](#the-password-window-opened-behind-tidewise)
- [Tidewise couldn't keep a job safe from a logout or restart](#tidewise-couldnt-keep-a-job-safe-from-a-logout-or-restart)

## The screen is black after choosing Restart while Tidewise was working

On KDE Plasma, choosing Restart while Tidewise installs or updates can end the desktop without restarting the
computer. You see a black screen. Tidewise's job and pacman may still be working. **Do not hold the power button and do
not pull the plug**: stopping pacman halfway can leave the system unable to start.

1. Press Ctrl+Alt+F2 to open a text console, and log in with your user name and password. If no login prompt appears,
   try Ctrl+Alt+F3.
2. Check whether pacman is still working:

```
sudo fuser /var/lib/pacman/db.lck
```

3. If it prints numbers, a program is still using pacman's lock. Wait a few minutes and run the same command again.
4. If it says the file does not exist, pacman has finished. Restart the computer:

```
sudo systemctl reboot
```

   If the restart is refused, Tidewise's job is still working: wait a few minutes and start again at step 2.
   **Never add `-i` or `--force`** to the command, even if the message suggests it: that stops the job halfway.
   After the restart, open Tidewise and check your apps.

5. If it prints nothing, pacman was stopped before it finished. **Do not restart yet.** Remove the lock it left behind:

```
sudo rm /var/lib/pacman/db.lck
```

   Then update the system, so that what was cut off is finished:

```
sudo pacman -Syu
```

   Restart only after that update finishes well, with the command in step 4. If it stops with an error, do not
   restart.

## Tidewise couldn't tell whether a job finished, or its job stopped reporting

pacman may still be working. **Do not restart yet.** Wait a few minutes, then check:

```
sudo fuser /var/lib/pacman/db.lck
```

- If it prints numbers, a program is still using pacman's lock. Wait longer and check again.
- If it says the file does not exist, pacman has finished. Open Tidewise and check your apps.
- If it prints nothing, pacman was stopped before it finished. **Do not restart yet.** Remove the lock:

```
sudo rm /var/lib/pacman/db.lck
```

  Then update the system:

```
sudo pacman -Syu
```

  Restart only after that update finishes well. If it stops with an error, do not restart.

## A package is half-written after the disk was full

If a file could not be written, pacman may have marked a package as installed although some of its files are missing.
Do not restart the computer yet: a half-written system package can stop it from starting.

1. Free some disk space.
2. Update in Tidewise. If Tidewise says there is nothing to update, that counts as finished well.
3. Reinstall the package that Tidewise's technical details name. Put its name in place of `<name>`:

```
sudo pacman -S <name>
```

Do this only after the update in step 2 has finished well. Installing a single package before that can leave your system
half updated.

## pacman's lock was left behind

While the file `/var/lib/pacman/db.lck` exists, nothing can be installed or updated. If a program stopped suddenly, the
file can stay behind. First check that nothing is using it:

```
sudo fuser /var/lib/pacman/db.lck
```

If it prints nothing, nothing is using the lock. Remove it:

```
sudo rm /var/lib/pacman/db.lck
```

If it prints numbers, a program is still working: wait for it. Removing the lock while a package manager is working can
damage the package database. If it says the file does not exist, there is no lock to remove.

If a job was running when the file was left behind, it was cut off: after removing the lock, run `sudo pacman -Syu`,
and restart only after it finishes well.

## The list of trusted keys is out of date

If Tidewise says a package's signature couldn't be trusted, run this in a terminal, then try again in Tidewise:

```
sudo pacman -Sy --needed archlinux-keyring && sudo pacman -Su
```

## Your password is refused after a few tries

After 3 failed tries (a closed password window counts), the account that password belongs to is locked for about 10 minutes. During that time even the right password is refused, in Tidewise and on its screen lock. Wait, then try again. These are Arch's default settings; yours may differ (/etc/security/faillock.conf). Restarting the computer also clears the count.

## Tidewise couldn't ask for your password

Nothing in your desktop session can show the password window. Nothing was changed. Log out and back in, then try again.
If it happens again, your desktop needs a polkit authentication agent.

## The password window opened behind Tidewise

Seen in one check, in a virtual machine with KDE's polkit agent: 1 of 4 password windows opened behind the Tidewise
window. Tidewise does not move windows.

## Tidewise couldn't keep a job safe from a logout or restart

Tidewise did not start the job. Nothing was changed. Tidewise needs systemd running the computer, as Arch Linux has by
default. Restart the computer, then try again. If it happens again, report it at
github.com/Cyber-Programmer/tidewise/issues.


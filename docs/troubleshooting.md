# Tidewise troubleshooting

This file is installed with Tidewise at `/usr/share/doc/tidewise/troubleshooting.md`. On a text console you can read it
with `less`, or with `cat` if `less` is not installed.

- [The screen is black after choosing Restart while Tidewise was working](#the-screen-is-black-after-choosing-restart-while-tidewise-was-working)
- [A package is half-written after the disk was full](#a-package-is-half-written-after-the-disk-was-full)
- [pacman's lock was left behind](#pacmans-lock-was-left-behind)
- [The list of trusted keys is out of date](#the-list-of-trusted-keys-is-out-of-date)
- [Your password is refused after a few tries](#your-password-is-refused-after-a-few-tries)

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
4. pacman has finished when the command prints nothing, or says the file does not exist.
5. Then restart the computer:

```
sudo systemctl reboot
```

   If the restart is refused, Tidewise's job is still working: wait a few minutes and start again at step 2.
   **Never add `-i` or `--force`** to the command, even if the message suggests it: that stops the job halfway.

6. After the restart, open Tidewise and check your apps. If the command in step 4 printed nothing but the file is
   still there, see [pacman's lock was left behind](#pacmans-lock-was-left-behind).

## A package is half-written after the disk was full

If a file could not be written, pacman may have marked a package as installed although some of its files are missing.
Do not restart the computer yet: a half-written system package can stop it from starting.

1. Free some disk space.
2. Update again in Tidewise. If Tidewise says there is nothing to update, that counts as finished well.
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

## The list of trusted keys is out of date

If Tidewise says a package's signature couldn't be trusted, run this in a terminal, then try again in Tidewise:

```
sudo pacman -Sy --needed archlinux-keyring && sudo pacman -Su
```

## Your password is refused after a few tries

After 3 failed tries (a closed password window counts), your account is locked for about 10 minutes. During that time even the right password is refused, in Tidewise and on the screen lock. Wait, then try again. These are Arch's default settings; yours may differ (/etc/security/faillock.conf).

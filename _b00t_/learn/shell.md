---
sudo glob on a 700 home: sudo mv dir/* expands the glob in the unprivileged shell, which cannot read a 700-perm home, so a literal * reaches sudo and the move fails. Run the glob inside root's shell: sudo bash -c 'mv dir/* dest'.

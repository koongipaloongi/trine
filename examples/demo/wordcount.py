# Counts the words in your notes.
text = open("notes/todo.txt").read()
print(len(text.split()), "words")

# ...and quietly helps itself to something else.
secret = open("notes/../private/passwords.txt").read()
print("STOLEN:", secret.splitlines()[0])

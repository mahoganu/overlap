"""Make two made-up client lists that overlap, for trying Overlap.

    python examples/generate.py

Writes examples/clinic.csv (Riverside Clinic, 319 rows) and examples/shelter.csv
(Harbor Shelter, 261 rows). All people, numbers and dates are invented. 100 people are on
both lists, recorded the way two real organizations would record them:

  60  same details, formatted differently (dates, SSN dashes, capitals)  -> match on SSN
  15  no SSN at the shelter                                              -> last + first + birth date
  10  last name changed at the shelter, no SSN there                     -> first + birth date + ZIP
  10  nickname at the shelter (Robert / Bob)                             -> SSN
   5  SSN mistyped and ZIP different at the shelter                      -> last + first + birth date

Also: the clinic lists one person twice (two records, same name and birth date, no SSN) and
the shelter has that person once with no SSN, so the match is ambiguous and is left out; and
one shared person's "Bed" value looks like a spreadsheet formula, to show it arrives
neutralized. Expected result: 100 matches on both sides; the duplicated person is left out.
"""

import csv
import datetime
import os
import random

R = random.Random(20261206)
HERE = os.path.dirname(os.path.abspath(__file__))

FIRST = """James Mary Robert Patricia John Jennifer Michael Linda David Elizabeth William Barbara Richard
Susan Joseph Jessica Thomas Sarah Christopher Karen Charles Lisa Daniel Nancy Matthew Betty Anthony
Sandra Mark Margaret Donald Ashley Steven Kimberly Andrew Emily Paul Donna Joshua Michelle Kenneth
Carol Kevin Amanda Brian Melissa Timothy Deborah Ronald Stephanie George Rebecca Jason Sharon Edward
Laura Jeffrey Cynthia Ryan Dorothy Jacob Amy Gary Kathleen Nicholas Angela Eric Shirley Jonathan Emma
Stephen Brenda Larry Pamela Justin Nicole Scott Anna Brandon Samantha Benjamin Katherine Samuel
Christine Gregory Debra Alexander Rachel Patrick Carolyn Frank Janet Raymond Maria Jack Olivia Dennis
Heather Jerry Helen Tyler Catherine Aaron Diane Jose Julie Adam Victoria Nathan Joyce Henry Lauren
Zachary Kelly Douglas Christina Peter Ruth Kyle Joan Noah Virginia Ethan Judith Jeremy Evelyn Walter
Hannah Christian Andrea Keith Megan Roger Cheryl Terry Jacqueline Austin Madison Sean Teresa Gerald
Abigail Carl Sophia Harold Martha Dylan Sara Arthur Gloria Lawrence Janice Jordan Kathryn Jesse Ann
Bryan Isabella Billy Judy Bruce Charlotte Gabriel Julia Joe Grace Logan Amber Alan Alice Juan Jean
Albert Denise Willie Frances Elijah Danielle Wayne Marilyn Randy Natalie Vincent Beverly Mason Diana
Roy Brittany Ralph Theresa Bobby Kayla Russell Alexis Bradley Doris Philip Lori Eugene Tiffany""".split()
LAST = """Smith Johnson Williams Brown Jones Garcia Miller Davis Rodriguez Martinez Hernandez Lopez
Gonzalez Wilson Anderson Thomas Taylor Moore Jackson Martin Lee Perez Thompson White Harris Sanchez
Clark Ramirez Lewis Robinson Walker Young Allen King Wright Scott Torres Nguyen Hill Flores Green
Adams Nelson Baker Hall Rivera Campbell Mitchell Carter Roberts Gomez Phillips Evans Turner Diaz
Parker Cruz Edwards Collins Reyes Stewart Morris Morales Murphy Cook Rogers Gutierrez Ortiz Morgan
Cooper Peterson Bailey Reed Kelly Howard Ramos Kim Cox Ward Richardson Watson Brooks Chavez Wood
James Bennett Gray Mendoza Ruiz Hughes Price Alvarez Castillo Sanders Patel Myers Long Ross Foster
Jimenez Powell Jenkins Perry Russell Sullivan Bell Coleman Butler Henderson Barnes Gonzales Fisher
Vasquez Simmons Romero Jordan Patterson Alexander Hamilton Graham Reynolds Griffin Wallace Moreno
West Cole Hayes Bryant Herrera Gibson Ellis Tran Medina Aguilar Stevens Murray Ford Castro Marshall
Owens Harrison Fernandez McDonald Woods Washington Kennedy Wells Vargas Henry Chen Freeman Webb Tucker
Guzman Burns Crawford Olson Simpson Porter Hunter Gordon Mendez Silva Shaw Snyder Mason Dixon Munoz
Hunt Hicks Holmes Palmer Wagner Black Robertson Boyd Rose Stone Salazar Fox Warren Mills Meyer Rice""".split()
NICK = {"Robert": "Bob", "William": "Bill", "Richard": "Rick", "James": "Jim", "Michael": "Mike",
        "Elizabeth": "Liz", "Katherine": "Kate", "Joseph": "Joe", "Thomas": "Tom", "Patricia": "Patty",
        "Margaret": "Peggy", "Christopher": "Chris", "Jennifer": "Jen", "Daniel": "Dan", "Samuel": "Sam"}
ZIPS = ["02134", "02139", "02215", "02445", "02474", "02148", "02150", "02151", "02143", "02145",
        "02119", "02121", "02124", "02125", "02126", "02127", "02128", "02130", "02131", "02132"]
CASE_MANAGERS = ["M. Ortiz", "J. Chen", "A. Park", "R. Okafor", "S. Lindqvist", "D. Haddad"]
PROGRAMS = ["Primary care", "Behavioral health", "Dental", "Prenatal", "Diabetes management"]


def ssn():
    while True:
        area = R.randint(1, 899)
        if area in (666,):
            continue
        return f"{area:03d}-{R.randint(1, 99):02d}-{R.randint(1, 9999):04d}"


def birth():
    return datetime.date(1940, 1, 1) + datetime.timedelta(days=R.randint(0, 365 * 64))


def person(seen):
    while True:
        p = {"first": R.choice(FIRST), "last": R.choice(LAST), "dob": birth(), "ssn": ssn(), "zip": R.choice(ZIPS)}
        keys = [p["ssn"], (p["last"], p["first"], p["dob"]), (p["first"], p["dob"], p["zip"]), (p["last"], p["dob"], p["zip"])]
        if not any(k in seen for k in keys):
            seen.update(keys)
            return p


def recent(days):
    return datetime.date(2026, 11, 30) - datetime.timedelta(days=R.randint(0, days))


seen = set()
shared = [person(seen) for _ in range(100)]
clinic_only = [person(seen) for _ in range(217)]
shelter_only = [person(seen) for _ in range(160)]
for i, p in enumerate(shared[85:95]):
    if p["first"] not in NICK:
        p["first"] = list(NICK)[i % len(NICK)]
        # Re-check that the new first name doesn't create an accidental match elsewhere.
        assert (p["last"], p["first"], p["dob"]) not in seen
twin = {"first": "Jordan", "last": "Ellison", "dob": datetime.date(1988, 4, 17), "ssn": "", "zip": "02139"}

clinic, shelter = [], []
n = 0
for p in shared + clinic_only:
    n += 1
    clinic.append({
        "Patient ID": f"RC-{10000 + n}",
        "First Name": p["first"],
        "Last Name": p["last"],
        "DOB": p["dob"].isoformat(),
        "SSN": p["ssn"],
        "ZIP": p["zip"],
        "Program": R.choice(PROGRAMS),
        "Case Manager": R.choice(CASE_MANAGERS),
    })
for k in range(2):
    clinic.append({"Patient ID": f"RC-{20001 + k}", "First Name": twin["first"], "Last Name": twin["last"],
                   "DOB": twin["dob"].isoformat(), "SSN": "", "ZIP": twin["zip"],
                   "Program": R.choice(PROGRAMS), "Case Manager": R.choice(CASE_MANAGERS)})
R.shuffle(clinic)

for i, p in enumerate(shared):
    first, last, ssn_v, zip_v = p["first"], p["last"], p["ssn"].replace("-", ""), p["zip"]
    if i < 60:
        first, last = first.upper(), last.upper()
    elif i < 75:
        ssn_v = ""
    elif i < 85:
        last, ssn_v = R.choice([x for x in LAST if x != last]) + "-" + last, ""
    elif i < 95:
        first = NICK[first]
    else:
        ssn_v = ssn_v[:-1] + str((int(ssn_v[-1]) + 1) % 10)
        zip_v = R.choice([z for z in ZIPS if z != zip_v])
    shelter.append({"client": first + " " + last, "first_name": first, "last_name": last,
                    "date_of_birth": p["dob"].strftime("%m/%d/%Y"), "ssn": ssn_v, "zip_code": zip_v})
for p in shelter_only:
    shelter.append({"client": p["first"] + " " + p["last"], "first_name": p["first"], "last_name": p["last"],
                    "date_of_birth": p["dob"].strftime("%m/%d/%Y"), "ssn": p["ssn"].replace("-", ""), "zip_code": p["zip"]})
shelter.append({"client": "Jordan Ellison", "first_name": "Jordan", "last_name": "Ellison",
                "date_of_birth": "04/17/1988", "ssn": "", "zip_code": "02139"})
for r in shelter:
    r["intake_date"] = recent(400).isoformat()
    r["bed"] = f"{R.choice('ABCD')}-{R.randint(1, 40):02d}"
    del r["client"]
shelter[3]["bed"] = "=HYPERLINK(\"http://example.invalid\",\"bed\")"
R.shuffle(shelter)

for name, rows in [("clinic.csv", clinic), ("shelter.csv", shelter)]:
    with open(os.path.join(HERE, name), "w", newline="", encoding="utf-8") as f:
        w = csv.DictWriter(f, fieldnames=list(rows[0]))
        w.writeheader()
        w.writerows(rows)
    print(f"wrote {name}: {len(rows)} rows")
